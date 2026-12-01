//! Profile and group CRUD. Everything that touches disk is `async` (Tokio blocking pool), so no
//! call blocks the UI thread; only pure constructors are synchronous.

use std::sync::Arc;

use redesk_core::RedeskError;
use redesk_core::ids::{GroupId, ProfileId};
use redesk_core::profile::{GroupFilter, Profile, ProfileQuery};

use crate::blocking::run_blocking;
use crate::common_types::{FfiProtocol, parse_id};
use crate::composition_root::CoreShared;
use crate::descriptor_types::{FfiSettingDescriptor, descriptors_for};
use crate::errors::CoreError;
use crate::profile_types::{FfiGroup, FfiProfile};

/// Which group a search covers.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiGroupFilter {
    Any,
    /// Profiles that are in no group.
    Root,
    Group {
        id: String,
    },
}

/// Search criteria; all set criteria must match. `text` is split on whitespace and every word
/// must occur (case-insensitive) in the name, host, username or a tag.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiProfileQuery {
    pub text: Option<String>,
    pub group: FfiGroupFilter,
    pub protocol: Option<FfiProtocol>,
    pub tag: Option<String>,
}

impl FfiProfileQuery {
    fn to_domain(&self) -> Result<ProfileQuery, RedeskError> {
        let group = match &self.group {
            FfiGroupFilter::Any => GroupFilter::Any,
            FfiGroupFilter::Root => GroupFilter::Root,
            FfiGroupFilter::Group { id } => GroupFilter::Group(parse_id::<GroupId>("group", id)?),
        };
        Ok(ProfileQuery {
            text: self.text.clone(),
            group,
            protocol: self.protocol.map(Into::into),
            tag: self.tag.clone(),
        })
    }
}

/// Profiles, groups and setting descriptors.
#[derive(Debug, uniffi::Object)]
pub struct ProfileApi {
    shared: Arc<CoreShared>,
}

impl ProfileApi {
    pub(crate) fn new(shared: Arc<CoreShared>) -> Arc<Self> {
        Arc::new(Self { shared })
    }
}

fn to_ffi(list: &[Profile]) -> Vec<FfiProfile> {
    list.iter().map(FfiProfile::from).collect()
}

#[uniffi::export]
impl ProfileApi {
    /// Sync, pure (no I/O): an unsaved profile with a fresh id, the protocol's default port and
    /// default settings. Edit it and pass it to `save`.
    pub fn new_profile(&self, name: String, protocol: FfiProtocol, host: String) -> FfiProfile {
        FfiProfile::from(&Profile::new(name, protocol.into(), host))
    }

    /// Sync, static data: the editor's field descriptors for `protocol`.
    pub fn descriptors(&self, protocol: FfiProtocol) -> Vec<FfiSettingDescriptor> {
        descriptors_for(protocol)
    }

    /// All profiles sorted by name.
    pub async fn list(&self) -> Result<Vec<FfiProfile>, CoreError> {
        let store = Arc::clone(&self.shared.profiles);
        run_blocking(move || Ok(to_ffi(&store.list()))).await
    }

    pub async fn search(&self, query: FfiProfileQuery) -> Result<Vec<FfiProfile>, CoreError> {
        let query = query.to_domain()?;
        let store = Arc::clone(&self.shared.profiles);
        run_blocking(move || Ok(to_ffi(&store.search(&query)))).await
    }

    pub async fn get(&self, id: String) -> Result<Option<FfiProfile>, CoreError> {
        let id: ProfileId = parse_id("id", &id)?;
        let store = Arc::clone(&self.shared.profiles);
        run_blocking(move || Ok(store.get(id).as_ref().map(FfiProfile::from))).await
    }

    /// Creates or updates. Validation failures return `CoreError::InvalidInput { field, .. }`.
    /// Unknown fields of the stored file are preserved. Changing host, port or user drops vault
    /// secrets saved for the old endpoint. Returns the stored version.
    pub async fn save(&self, profile: FfiProfile) -> Result<FfiProfile, CoreError> {
        let id: ProfileId = parse_id("id", &profile.id)?;
        let service = Arc::clone(&self.shared.profile_service);
        run_blocking(move || {
            let existing = service.profiles().get(id);
            let merged = profile.into_domain(existing)?;
            Ok(FfiProfile::from(&service.save(merged)?))
        })
        .await
    }

    /// Deletes the profile and its vault secrets. `Conflict` while it is another profile's tunnel.
    pub async fn delete(&self, id: String) -> Result<(), CoreError> {
        let id: ProfileId = parse_id("id", &id)?;
        let service = Arc::clone(&self.shared.profile_service);
        run_blocking(move || service.delete(id).map(drop)).await
    }

    /// Saves a copy named `"<name> (copy)"` (vault secrets are not copied).
    pub async fn duplicate(&self, id: String) -> Result<FfiProfile, CoreError> {
        let id: ProfileId = parse_id("id", &id)?;
        let store = Arc::clone(&self.shared.profiles);
        run_blocking(move || Ok(FfiProfile::from(&store.duplicate(id)?))).await
    }

    pub async fn list_groups(&self) -> Result<Vec<FfiGroup>, CoreError> {
        let groups = Arc::clone(&self.shared.groups);
        run_blocking(move || Ok(groups.list().iter().map(FfiGroup::from).collect())).await
    }

    pub async fn create_group(
        &self,
        name: String,
        parent: Option<String>,
    ) -> Result<FfiGroup, CoreError> {
        let parent = parse_opt_group(parent.as_deref())?;
        let groups = Arc::clone(&self.shared.groups);
        run_blocking(move || Ok(FfiGroup::from(&groups.create(&name, parent)?))).await
    }

    pub async fn rename_group(&self, id: String, name: String) -> Result<(), CoreError> {
        let id: GroupId = parse_id("id", &id)?;
        let groups = Arc::clone(&self.shared.groups);
        run_blocking(move || groups.rename(id, &name)).await
    }

    pub async fn set_group_parent(
        &self,
        id: String,
        parent: Option<String>,
    ) -> Result<(), CoreError> {
        let id: GroupId = parse_id("id", &id)?;
        let parent = parse_opt_group(parent.as_deref())?;
        let groups = Arc::clone(&self.shared.groups);
        run_blocking(move || groups.set_parent(id, parent)).await
    }

    /// Deletes the group; its profiles move to the root.
    pub async fn delete_group(&self, id: String) -> Result<(), CoreError> {
        let id: GroupId = parse_id("id", &id)?;
        let groups = Arc::clone(&self.shared.groups);
        let profiles = Arc::clone(&self.shared.profiles);
        run_blocking(move || groups.delete(id, &profiles)).await
    }
}

fn parse_opt_group(text: Option<&str>) -> Result<Option<GroupId>, RedeskError> {
    text.map(|t| parse_id::<GroupId>("parent", t)).transpose()
}
