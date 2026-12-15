use crate::{error::AppError, storage};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// An ordered list of presentation identifiers, and those already sung in the service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: Uuid,
    pub name: String,
    pub presentation_ids: Vec<Uuid>,
    /// Songs of the list already sung (shown live from it, or ticked by hand).
    #[serde(default)]
    pub sung: Vec<Uuid>,
}

pub struct PlaylistManager {
    pub playlists: Vec<Playlist>,
    pub dir: PathBuf,
}

fn validate_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(AppError::BadRequest(
            "playlist name must be 1-100 characters".into(),
        ));
    }
    Ok(name.to_string())
}

impl PlaylistManager {
    pub fn load(dir: PathBuf) -> Result<Self, AppError> {
        std::fs::create_dir_all(&dir)?;
        let mut playlists = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("plist") {
                continue;
            }
            match storage::read_json::<Playlist>(&path) {
                Ok(p) => playlists.push(p),
                Err(e) => tracing::warn!("Skipping {}: {e}", path.display()),
            }
        }
        playlists.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(Self { playlists, dir })
    }
    pub fn list(&self) -> &[Playlist] {
        &self.playlists
    }

    fn file(&self, id: Uuid) -> PathBuf {
        self.dir.join(format!("{}.plist", id))
    }

    pub fn get(&self, id: Uuid) -> Result<&Playlist, AppError> {
        self.playlists
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| AppError::NotFound(format!("playlist {id}")))
    }
    pub fn create(
        &mut self,
        name: &str,
        presentation_ids: Vec<Uuid>,
    ) -> Result<Playlist, AppError> {
        let playlist = Playlist {
            id: Uuid::new_v4(),
            name: validate_name(name)?,
            presentation_ids,
            sung: Vec::new(),
        };
        storage::write_json(&self.file(playlist.id), &playlist)?;
        self.playlists.push(playlist.clone());
        Ok(playlist)
    }
    /// `sung: None` keeps the marks (clients that don't know them). Marks of songs no longer
    /// in the list are dropped.
    pub fn update(
        &mut self,
        id: Uuid,
        name: &str,
        presentation_ids: Vec<Uuid>,
        sung: Option<Vec<Uuid>>,
    ) -> Result<Playlist, AppError> {
        let name = validate_name(name)?;
        let pos = self
            .playlists
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| AppError::NotFound(format!("playlist {id}")))?;
        let mut marks = Vec::new();
        for s in sung.unwrap_or_else(|| self.playlists[pos].sung.clone()) {
            if presentation_ids.contains(&s) && !marks.contains(&s) {
                marks.push(s);
            }
        }
        let updated = Playlist {
            id,
            name,
            presentation_ids,
            sung: marks,
        };
        storage::write_json(&self.file(id), &updated)?;
        self.playlists[pos] = updated.clone();
        Ok(updated)
    }
    /// Marks a song of the list as sung. False when it isn't in the list or already was.
    pub fn mark_sung(&mut self, id: Uuid, presentation_id: Uuid) -> Result<bool, AppError> {
        let p = self.get(id)?;
        if !p.presentation_ids.contains(&presentation_id) || p.sung.contains(&presentation_id) {
            return Ok(false);
        }
        let mut sung = p.sung.clone();
        sung.push(presentation_id);
        let (name, ids) = (p.name.clone(), p.presentation_ids.clone());
        self.update(id, &name, ids, Some(sung))?;
        Ok(true)
    }
    pub fn delete(&mut self, id: Uuid) -> Result<(), AppError> {
        let pos = self
            .playlists
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| AppError::NotFound(format!("playlist {id}")))?;
        std::fs::remove_file(self.file(id))?;
        self.playlists.remove(pos);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sung_marks_follow_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = PlaylistManager::load(dir.path().to_path_buf()).unwrap();
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let p = m.create("Sunday", vec![a, b]).unwrap();
        assert!(p.sung.is_empty());
        assert!(m.mark_sung(p.id, a).unwrap());
        assert!(!m.mark_sung(p.id, a).unwrap());
        assert!(!m.mark_sung(p.id, c).unwrap());
        // Reordering without marks keeps them; removing a song drops its mark.
        assert_eq!(m.update(p.id, "Sunday", vec![b, a], None).unwrap().sung, vec![a]);
        assert!(m.update(p.id, "Sunday", vec![b], None).unwrap().sung.is_empty());
        assert_eq!(m.update(p.id, "Sunday", vec![b, c], Some(vec![c, a])).unwrap().sung, vec![c]);
        // Saved, and older files without marks still load.
        let again = PlaylistManager::load(dir.path().to_path_buf()).unwrap();
        assert_eq!(again.get(p.id).unwrap().sung, vec![c]);
        std::fs::write(dir.path().join(format!("{}.plist", a)), format!(r#"{{"id":"{a}","name":"Old","presentation_ids":[]}}"#)).unwrap();
        assert!(PlaylistManager::load(dir.path().to_path_buf()).unwrap().get(a).unwrap().sung.is_empty());
    }
}
