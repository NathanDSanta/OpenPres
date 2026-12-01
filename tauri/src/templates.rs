//! Group templates for importing songs: how imported slides are assigned to groups.
//! A template is a list of names used once (`prefix`), then a list repeated until the end
//! (`repeat`). `{n}` is replaced by a counter that starts at `start` and grows once per
//! repetition.
//!
//! The import picks a template by itself from how the song is built, read from its numbers
//! (`1.`, `2.`, `R.`): the admin chooses which template goes with each shape (`auto`).

use crate::{error::AppError, storage::JsonDoc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportTemplate {
    #[serde(default = "Uuid::new_v4", deserialize_with = "crate::storage::ids::new_if_empty")]
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub prefix: Vec<String>,
    #[serde(default)]
    pub repeat: Vec<String>,
    #[serde(default = "one")]
    pub start: u32,
}

fn one() -> u32 {
    1
}

/// The template the import uses by itself for each shape of song. None: the import names
/// the verses and choruses itself ("Verse 1", "Chorus"…).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoTemplates {
    /// Only verses (1., 2., 3.), no chorus.
    #[serde(default)]
    pub verses: Option<Uuid>,
    /// The chorus comes second, after verse 1, and is sung again after the others.
    #[serde(default)]
    pub chorus_second: Option<Uuid>,
    /// Every verse has its own chorus after it (1., R., 2., R.…, each different).
    #[serde(default)]
    pub chorus_each: Option<Uuid>,
    /// Anything else: the chorus first, a different last chorus, a bridge…
    #[serde(default)]
    pub other: Option<Uuid>,
}

impl AutoTemplates {
    fn ids_mut(&mut self) -> [&mut Option<Uuid>; 4] {
        [&mut self.verses, &mut self.chorus_second, &mut self.chorus_each, &mut self.other]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplatesFile {
    pub templates: Vec<ImportTemplate>,
    /// Missing in files from before the automatic choice: filled in on load.
    #[serde(default)]
    pub auto: Option<AutoTemplates>,
}

/// The id of a built-in template (stable, so the automatic choice can point at it).
fn builtin_id(name: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, name.as_bytes())
}

const VERSE_CHORUS_VERSES: &str = "Verse 1, Chorus, then verses";
const NUMBERED_VERSES: &str = "Numbered verses";
const PAIRS: &str = "Verse / Chorus pairs";

impl TemplatesFile {
    /// The built-in templates for the shapes they were made for, where they still exist.
    fn default_auto(&self) -> AutoTemplates {
        let pick = |name: &str| {
            let id = builtin_id(name);
            self.templates.iter().any(|t| t.id == id).then_some(id)
        };
        AutoTemplates { verses: pick(NUMBERED_VERSES), chorus_second: pick(VERSE_CHORUS_VERSES), chorus_each: pick(PAIRS), other: None }
    }

    /// Fills in the automatic choice when the file has none, and forgets templates that
    /// were deleted. Says whether anything changed.
    pub fn tidy(&mut self) -> bool {
        let before = self.auto.clone();
        let mut auto = self.auto.take().unwrap_or_else(|| self.default_auto());
        for id in auto.ids_mut() {
            if id.is_some_and(|id| !self.templates.iter().any(|t| t.id == id)) {
                *id = None;
            }
        }
        self.auto = Some(auto);
        self.auto != before
    }
}

impl Default for TemplatesFile {
    fn default() -> Self {
        let t = |name: &str, prefix: &[&str], repeat: &[&str], start: u32| ImportTemplate {
            id: builtin_id(name),
            name: name.into(),
            prefix: prefix.iter().map(|s| s.to_string()).collect(),
            repeat: repeat.iter().map(|s| s.to_string()).collect(),
            start,
        };
        let mut file = Self {
            templates: vec![
                t(VERSE_CHORUS_VERSES, &["Verse 1", "Chorus"], &["Verse {n}"], 2),
                t(NUMBERED_VERSES, &[], &["Verse {n}"], 1),
                t(PAIRS, &[], &["Verse {n}", "Chorus {n}"], 1),
            ],
            auto: None,
        };
        file.tidy();
        file
    }
}

pub fn validate(file: &TemplatesFile) -> Result<(), AppError> {
    for t in &file.templates {
        if t.name.trim().is_empty() {
            return Err(AppError::BadRequest("template names cannot be empty".into()));
        }
        if t.prefix.is_empty() && t.repeat.is_empty() {
            return Err(AppError::BadRequest(format!(
                "template `{}` needs at least one group",
                t.name
            )));
        }
        if t.prefix.iter().chain(&t.repeat).any(|g| g.trim().is_empty() || g.contains([',', '\n'])) {
            return Err(AppError::BadRequest(format!(
                "template `{}` has an empty group name or a comma",
                t.name
            )));
        }
    }
    Ok(())
}

pub fn load(path: PathBuf) -> Result<JsonDoc<TemplatesFile>, AppError> {
    let existed = path.exists();
    let mut doc = JsonDoc::<TemplatesFile>::load(path)?;
    let changed = doc.value.tidy();
    if !existed || changed {
        doc.save()?;
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_templates_are_chosen_for_their_shapes() {
        let file = TemplatesFile::default();
        let auto = file.auto.clone().unwrap();
        assert_eq!(auto.verses, Some(builtin_id(NUMBERED_VERSES)));
        assert_eq!(auto.chorus_second, Some(builtin_id(VERSE_CHORUS_VERSES)));
        assert_eq!(auto.chorus_each, Some(builtin_id(PAIRS)));
        assert_eq!(auto.other, None);
    }

    #[test]
    fn older_files_get_the_choice_and_deleted_templates_are_forgotten() {
        let mut old: TemplatesFile = serde_json::from_str(&format!(
            r#"{{"templates":[{{"id":"{}","name":"Mine","repeat":["Strofa {{n}}"]}},{{"id":"{}","name":"{NUMBERED_VERSES}","repeat":["Verse {{n}}"]}}]}}"#,
            Uuid::from_u128(7),
            builtin_id(NUMBERED_VERSES)
        ))
        .unwrap();
        assert!(old.tidy());
        let auto = old.auto.clone().unwrap();
        assert_eq!(auto.verses, Some(builtin_id(NUMBERED_VERSES)));
        assert_eq!(auto.chorus_second, None);

        // The admin points a shape at their own template, then deletes it.
        old.auto.as_mut().unwrap().chorus_second = Some(Uuid::from_u128(7));
        assert!(!old.tidy());
        old.templates.retain(|t| t.id != Uuid::from_u128(7));
        assert!(old.tidy());
        assert_eq!(old.auto.unwrap().chorus_second, None);
    }
}
