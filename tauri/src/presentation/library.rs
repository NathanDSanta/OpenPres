use super::{Presentation, PresentationSummary};
use crate::{
    error::AppError,
    presentation::{parser, serializer},
    storage,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use uuid::Uuid;

const PRES_EXT: &str = ".pres";

/// A library is just a folder on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Library {
    pub id: Uuid,
    pub name: String,
    pub path: PathBuf,
}

pub struct LibraryManager {
    pub libraries: Vec<Library>,
    pub root: PathBuf,
    index: Mutex<Index>,
}

/// What the song lists show, kept in memory so a list doesn't open and parse every file
/// (10,000 songs: 230 ms and more each time). A library is read again when its folder
/// changed (a file added, removed or renamed there; the app's own saves update the index
/// themselves), and every library at most once a minute in case a file was edited in place
/// outside the app; either way only the files whose time or size changed are parsed.
#[derive(Default)]
struct Index {
    entries: HashMap<Uuid, Entry>,
    /// Each library folder's modification time when it was last read.
    scanned: HashMap<Uuid, Option<SystemTime>>,
    /// When every file was last checked.
    checked: Option<std::time::Instant>,
}

/// How often every file is checked for changes made outside the app.
const FULL_CHECK: std::time::Duration = std::time::Duration::from_secs(60);

struct Entry {
    library: Uuid,
    summary: PresentationSummary,
    nameid: String,
    /// The title in lower case, for sorting.
    title_key: String,
    modified: Option<SystemTime>,
    len: u64,
}

impl Entry {
    fn new(library: Uuid, p: &Presentation, file: Option<&std::fs::Metadata>) -> Self {
        let summary = p.summary();
        Self {
            library,
            title_key: summary.title.to_lowercase(),
            summary,
            nameid: p.nameid.clone(),
            modified: file.and_then(|m| m.modified().ok()),
            len: file.map_or(0, |m| m.len()),
        }
    }
}

fn folder_time(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn presentation_id(file_name: &str) -> Option<Uuid> {
    file_name.strip_suffix(PRES_EXT).and_then(|stem| Uuid::parse_str(stem).ok())
}

fn library_id(name: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, name.as_bytes())
}

fn validate_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    let invalid = name.is_empty()
        || name.len() > 100
        || name.starts_with(".")
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(|c| c.is_control());
    if invalid {
        return Err(AppError::BadRequest(
                "library name must be 1-100 characters, not start with '.', and avoid / \\ : * ? \" < > |".into(),
                ));
    }
    Ok(name.to_string())
}

fn sort_libraries(libraries: &mut [Library]) {
    libraries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
}

impl LibraryManager {
    pub fn load(root: PathBuf) -> Result<Self, AppError> {
        std::fs::create_dir_all(&root)?;
        let mut libraries = Vec::new();
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".") {
                continue;
            }
            libraries.push(Library {
                id: library_id(&name),
                name,
                path: entry.path(),
            });
        }
        sort_libraries(&mut libraries);
        Ok(Self { libraries, root, index: Mutex::new(Index::default()) })
    }
    pub fn list(&self) -> &[Library] {
        &self.libraries
    }
    pub fn get(&self, id: Uuid) -> Result<&Library, AppError> {
        self.libraries
            .iter()
            .find(|l| l.id == id)
            .ok_or_else(|| AppError::NotFound(format!("library {id}")))
    }

    pub fn create(&mut self, name: &str) -> Result<Library, AppError> {
        let name = validate_name(name)?;
        if self
            .libraries
            .iter()
            .any(|l| l.name.eq_ignore_ascii_case(&name))
        {
            return Err(AppError::Conflict(format!(
                "Library `{name}` already exists"
            )));
        }
        let path = self.root.join(&name);
        std::fs::create_dir_all(&path)?;
        let library = Library {
            id: library_id(&name),
            name,
            path,
        };
        self.libraries.push(library.clone());
        sort_libraries(&mut self.libraries);
        Ok(library)
    }

    /// Deletes the folder and EVERYTHING in it. There is no undo
    pub fn delete(&mut self, id: Uuid) -> Result<(), AppError> {
        let pos = self
            .libraries
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| AppError::NotFound(format!("library {id}")))?;
        std::fs::remove_dir_all(&self.libraries[pos].path)?;
        let removed = self.libraries.remove(pos);
        let mut index = self.index();
        index.entries.retain(|_, e| e.library != removed.id);
        index.scanned.remove(&removed.id);
        Ok(())
    }

    // --------File Helpers--------
    fn pres_path(lib: &Library, id: Uuid) -> PathBuf {
        lib.path.join(format!("{}{}", id, PRES_EXT))
    }

    fn locate(&self, id: Uuid) -> Result<&Library, AppError> {
        self.libraries
            .iter()
            .find(|l| Self::pres_path(l, id).exists())
            .ok_or_else(|| AppError::NotFound(format!("presentation {id}")))
    }

    fn read_presentation(lib: &Library, id: Uuid) -> Result<Presentation, AppError> {
        let text = storage::read_text(&Self::pres_path(lib, id))?;
        parser::parse(id, &text)
    }

    fn write_presentation(&self, lib: &Library, p: &Presentation) -> Result<(), AppError> {
        p.layer()?;
        if p.metadata.contains_key(super::META_THEME) && p.theme_id().is_none() {
            return Err(AppError::BadRequest(
                "metadata `theme` must be a valid Id".into(),
            ));
        }
        let text = serializer::serialize(p)?;
        let path = Self::pres_path(lib, p.id);
        self.changing(&[lib], || storage::write_text(&path, &text))?;
        let file = std::fs::metadata(&path).ok();
        self.index().entries.insert(p.id, Entry::new(lib.id, p, file.as_ref()));
        Ok(())
    }

    fn index(&self) -> std::sync::MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs a change of the app's own in these library folders. A folder the index was up to
    /// date with stays so (the caller updates its entries); one that had changed outside the
    /// app before is read again on the next list.
    fn changing<T>(&self, libs: &[&Library], change: impl FnOnce() -> Result<T, AppError>) -> Result<T, AppError> {
        let before: Vec<_> = libs.iter().map(|l| (l.id, folder_time(&l.path))).collect();
        let result = change();
        let mut index = self.index();
        for (lib, (id, was)) in libs.iter().zip(before) {
            if index.scanned.get(&id) == Some(&was) {
                index.scanned.insert(id, folder_time(&lib.path));
            }
        }
        result
    }

    /// Brings the index up to date with the library folders (reading only what changed).
    fn refresh(&self, index: &mut Index) {
        let ids: HashSet<Uuid> = self.libraries.iter().map(|l| l.id).collect();
        index.entries.retain(|_, e| ids.contains(&e.library));
        index.scanned.retain(|id, _| ids.contains(id));
        let full = index.checked.is_none_or(|t| t.elapsed() >= FULL_CHECK);
        if full {
            index.checked = Some(std::time::Instant::now());
        }
        for lib in &self.libraries {
            let time = folder_time(&lib.path);
            if !full && index.scanned.get(&lib.id) == Some(&time) {
                continue;
            }
            Self::scan(lib, index);
            index.scanned.insert(lib.id, time);
        }
    }

    fn scan(lib: &Library, index: &mut Index) {
        let Ok(dir) = std::fs::read_dir(&lib.path) else {
            index.entries.retain(|_, e| e.library != lib.id);
            return;
        };
        let mut seen = HashSet::new();
        for file in dir.flatten() {
            let name = file.file_name().to_string_lossy().to_string();
            let Some(id) = presentation_id(&name) else { continue };
            let meta = file.metadata().ok();
            let (modified, len) = (meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map_or(0, |m| m.len()));
            seen.insert(id);
            let unchanged = index.entries.get(&id).is_some_and(|e| e.library == lib.id && e.modified == modified && e.len == len);
            if unchanged {
                continue;
            }
            match Self::read_presentation(lib, id) {
                Ok(p) => {
                    index.entries.insert(id, Entry::new(lib.id, &p, meta.as_ref()));
                }
                Err(e) => {
                    tracing::warn!("skipping {name}: {e}");
                    index.entries.remove(&id);
                }
            }
        }
        index.entries.retain(|id, e| e.library != lib.id || seen.contains(id));
    }

    /// Reads every library now (at start-up, so the first list is quick).
    pub fn warm(&self) {
        let mut index = self.index();
        self.refresh(&mut index);
    }

    /// The presentations of one library, by name.
    pub fn list_presentations(&self, library_id: Uuid) -> Result<Vec<PresentationSummary>, AppError> {
        self.get(library_id)?;
        let mut index = self.index();
        self.refresh(&mut index);
        let mut list: Vec<&Entry> = index.entries.values().filter(|e| e.library == library_id).collect();
        list.sort_by(|a, b| a.nameid.cmp(&b.nameid));
        Ok(list.into_iter().map(|e| e.summary.clone()).collect())
    }

    /// Every presentation of every library, by title, each with its library.
    pub fn list_all_presentations(&self) -> Vec<PresentationSummary> {
        let mut index = self.index();
        self.refresh(&mut index);
        let names: HashMap<Uuid, &str> = self.libraries.iter().map(|l| (l.id, l.name.as_str())).collect();
        let mut list: Vec<&Entry> = index.entries.values().collect();
        list.sort_by(|a, b| a.title_key.cmp(&b.title_key).then_with(|| a.nameid.cmp(&b.nameid)));
        list.into_iter()
            .map(|e| {
                let mut summary = e.summary.clone();
                summary.library_id = Some(e.library);
                summary.library_name = names.get(&e.library).map(|n| n.to_string());
                summary
            })
            .collect()
    }

    pub fn create_presentation(
        &self,
        library_id: Uuid,
        mut p: Presentation,
    ) -> Result<Presentation, AppError> {
        let lib = self.get(library_id)?;
        p.id = Uuid::new_v4();
        self.write_presentation(lib, &p)?;
        Ok(p)
    }

    pub fn get_presentation(&self, id: Uuid) -> Result<Presentation, AppError> {
        let lib = self.locate(id)?;
        Self::read_presentation(lib, id)
    }

    /// The library a presentation is in.
    pub fn library_of(&self, id: Uuid) -> Option<Uuid> {
        self.locate(id).ok().map(|l| l.id)
    }

    pub fn get_raw(&self, id: Uuid) -> Result<String, AppError> {
        let lib = self.locate(id)?;
        storage::read_text(&Self::pres_path(lib, id))
    }

    pub fn save_presentation(&self, p: &mut Presentation) -> Result<(), AppError> {
        let lib = self.locate(p.id)?;
        p.prune_arrangements();
        self.write_presentation(lib, p)
    }
    /// Moves a presentation file to another library.
    pub fn move_presentation(&self, id: Uuid, library_id: Uuid) -> Result<(), AppError> {
        let from = self.locate(id)?;
        let to = self.get(library_id)?;
        if from.id == to.id {
            return Ok(());
        }
        let (src, dst) = (Self::pres_path(from, id), Self::pres_path(to, id));
        self.changing(&[from, to], || {
            if std::fs::rename(&src, &dst).is_err() {
                std::fs::copy(&src, &dst)?;
                std::fs::remove_file(&src)?;
            }
            Ok(())
        })?;
        let file = std::fs::metadata(&dst).ok();
        if let Some(entry) = self.index().entries.get_mut(&id) {
            entry.library = to.id;
            entry.modified = file.as_ref().and_then(|m| m.modified().ok());
            entry.len = file.as_ref().map_or(0, |m| m.len());
        }
        Ok(())
    }

    /// Number of presentations in every library.
    pub fn count_presentations(&self) -> usize {
        let mut index = self.index();
        self.refresh(&mut index);
        index.entries.len()
    }

    pub fn delete_presentation(&self, id: Uuid) -> Result<(), AppError> {
        let lib = self.locate(id)?;
        self.changing(&[lib], || Ok(std::fs::remove_file(Self::pres_path(lib, id))?))?;
        self.index().entries.remove(&id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str) -> Presentation {
        parser::parse(Uuid::nil(), &format!("title: {title}\n###\n---Verse 1---\nLa la\n")).unwrap()
    }

    fn manager() -> (LibraryManager, PathBuf) {
        let root = std::env::temp_dir().join(format!("openpres-index-{}", Uuid::new_v4()));
        let mut m = LibraryManager::load(root.clone()).unwrap();
        m.create("Songs").unwrap();
        m.create("Hymns").unwrap();
        (m, root)
    }

    fn titles(list: &[PresentationSummary]) -> Vec<&str> {
        list.iter().map(|p| p.title.as_str()).collect()
    }

    #[test]
    fn lists_follow_the_apps_own_changes() {
        let (m, root) = manager();
        let songs = m.libraries.iter().find(|l| l.name == "Songs").unwrap().id;
        let hymns = m.libraries.iter().find(|l| l.name == "Hymns").unwrap().id;
        let b = m.create_presentation(songs, song("Beta")).unwrap();
        let a = m.create_presentation(songs, song("alpha")).unwrap();
        assert_eq!(titles(&m.list_all_presentations()), ["alpha", "Beta"], "by title, ignoring case");

        let mut renamed = m.get_presentation(b.id).unwrap();
        renamed.metadata.insert("title".into(), "Gamma".into());
        m.save_presentation(&mut renamed).unwrap();
        assert_eq!(titles(&m.list_all_presentations()), ["alpha", "Gamma"]);

        m.move_presentation(a.id, hymns).unwrap();
        assert_eq!(titles(&m.list_presentations(hymns).unwrap()), ["alpha"]);
        assert_eq!(m.list_all_presentations()[0].library_name.as_deref(), Some("Hymns"));

        m.delete_presentation(b.id).unwrap();
        assert_eq!(titles(&m.list_all_presentations()), ["alpha"]);
        assert_eq!(m.count_presentations(), 1);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn files_added_or_removed_outside_the_app_are_noticed() {
        let (m, root) = manager();
        let songs = m.libraries.iter().find(|l| l.name == "Songs").unwrap();
        let (songs_id, path) = (songs.id, songs.path.clone());
        m.create_presentation(songs_id, song("First")).unwrap();
        assert_eq!(m.list_all_presentations().len(), 1);

        // Copied in by hand.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let id = Uuid::new_v4();
        std::fs::write(path.join(format!("{id}.pres")), "title: Copied\n###\n---Verse 1---\nLa\n").unwrap();
        assert_eq!(titles(&m.list_presentations(songs_id).unwrap()), ["Copied", "First"]);

        // Deleted by hand.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::remove_file(path.join(format!("{id}.pres"))).unwrap();
        assert_eq!(titles(&m.list_all_presentations()), ["First"]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn files_edited_in_place_are_noticed_by_the_regular_check() {
        let (m, root) = manager();
        let songs = m.libraries.iter().find(|l| l.name == "Songs").unwrap().id;
        let p = m.create_presentation(songs, song("Kept")).unwrap();
        m.warm();
        // Changing a file's text in place doesn't touch the folder: until the next full check
        // the list keeps what it read (the song itself is always read from its file).
        let file = m.get(songs).unwrap().path.join(format!("{}.pres", p.id));
        std::fs::write(&file, "title: Edited\n###\n---Verse 1---\nLa la la\n").unwrap();
        assert_eq!(titles(&m.list_all_presentations()), ["Kept"]);
        assert_eq!(m.get_presentation(p.id).unwrap().title(), Some("Edited"));
        m.index().checked = None;
        assert_eq!(titles(&m.list_all_presentations()), ["Edited"]);
        std::fs::remove_dir_all(root).ok();
    }
}
