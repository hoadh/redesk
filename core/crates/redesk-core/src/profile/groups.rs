//! Profile groups (folders), stored in one `groups.toml` next to `profiles\`:
//!
//! ```toml
//! schema_version = 1
//! [[group]]
//! id = "..."
//! name = "Lab"
//! parent = "..."   # optional
//! ```
//!
//! Deleting a group moves its profiles to the root and re-parents its child groups to the
//! deleted group's parent. A profile whose group id is unknown is treated as being in the root.

use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use serde::{Deserialize, Serialize};

use super::store::ProfileStore;
use super::validation::MAX_NAME_LEN;
use crate::atomic_file::{load_or_default, write_toml};
use crate::error::{RedeskError, Result};
use crate::ids::GroupId;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<GroupId>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct GroupsFile {
    schema_version: u32,
    #[serde(rename = "group")]
    groups: Vec<Group>,
    #[serde(flatten)]
    extra: toml::Table,
}

impl Default for GroupsFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            groups: Vec::new(),
            extra: toml::Table::new(),
        }
    }
}

#[derive(Debug)]
pub struct GroupStore {
    path: PathBuf,
    file: RwLock<GroupsFile>,
}

impl GroupStore {
    /// Opens `groups.toml`. A missing file means no groups; a corrupt one is moved aside and
    /// reported in the second tuple element.
    pub fn open(path: impl Into<PathBuf>) -> Result<(Self, Option<RedeskError>)> {
        let path = path.into();
        let (file, warning) = load_or_default::<GroupsFile>(&path)?;
        Ok((
            Self {
                path,
                file: RwLock::new(file),
            },
            warning,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn list(&self) -> Vec<Group> {
        let mut groups = self
            .file
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .groups
            .clone();
        groups.sort_by_key(|g| g.name.to_lowercase());
        groups
    }

    pub fn get(&self, id: GroupId) -> Option<Group> {
        self.file
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .groups
            .iter()
            .find(|g| g.id == id)
            .cloned()
    }

    pub fn create(&self, name: &str, parent: Option<GroupId>) -> Result<Group> {
        let name = clean_name(name)?;
        let group = Group {
            id: GroupId::new(),
            name,
            parent,
            extra: toml::Table::new(),
        };
        self.update(|groups| {
            check_parent(groups, group.id, parent)?;
            groups.push(group.clone());
            Ok(())
        })?;
        Ok(group)
    }

    pub fn rename(&self, id: GroupId, name: &str) -> Result<()> {
        let name = clean_name(name)?;
        self.update(|groups| {
            find_mut(groups, id)?.name = name;
            Ok(())
        })
    }

    /// Moves a group under `parent` (`None` = root). Rejects cycles.
    pub fn set_parent(&self, id: GroupId, parent: Option<GroupId>) -> Result<()> {
        self.update(|groups| {
            check_parent(groups, id, parent)?;
            find_mut(groups, id)?.parent = parent;
            Ok(())
        })
    }

    /// Deletes a group; its profiles move to the root (persisted before the group is removed).
    pub fn delete(&self, id: GroupId, profiles: &ProfileStore) -> Result<()> {
        let group = self
            .get(id)
            .ok_or_else(|| RedeskError::not_found("group"))?;
        profiles.clear_group(id)?;
        self.update(|groups| {
            groups.retain(|g| g.id != id);
            for child in groups.iter_mut().filter(|g| g.parent == Some(id)) {
                child.parent = group.parent;
            }
            Ok(())
        })
    }

    /// Applies `edit` to a copy, persists it, then publishes it (memory never gets ahead of disk).
    fn update<T>(&self, edit: impl FnOnce(&mut Vec<Group>) -> Result<T>) -> Result<T> {
        let mut guard = self.file.write().unwrap_or_else(PoisonError::into_inner);
        let mut next = guard.clone();
        let out = edit(&mut next.groups)?;
        write_toml(&self.path, &next)?;
        *guard = next;
        Ok(out)
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN || name.chars().any(char::is_control)
    {
        return Err(RedeskError::invalid(
            "name",
            "must be 1-128 characters without control characters",
        ));
    }
    Ok(name.to_owned())
}

fn find_mut(groups: &mut [Group], id: GroupId) -> Result<&mut Group> {
    groups
        .iter_mut()
        .find(|g| g.id == id)
        .ok_or_else(|| RedeskError::not_found("group"))
}

/// `parent` must exist and must not be `id` or one of its descendants.
fn check_parent(groups: &[Group], id: GroupId, parent: Option<GroupId>) -> Result<()> {
    let mut cursor = parent;
    while let Some(current) = cursor {
        if current == id {
            return Err(RedeskError::invalid(
                "parent",
                "a group cannot be moved into itself",
            ));
        }
        let node = groups
            .iter()
            .find(|g| g.id == current)
            .ok_or_else(|| RedeskError::invalid("parent", "parent group does not exist"))?;
        cursor = node.parent;
    }
    Ok(())
}
