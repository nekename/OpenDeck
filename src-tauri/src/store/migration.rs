//! One-time (idempotent, re-runnable) sweep that converts legacy `profiles/<device>/<id>.json`
//! files into the new `profiles_v2/<device>/<uuid>/` format. Intended to run once at startup,
//! before anything else touches profile data.

use crate::shared::{Profile, config_dir};
use crate::store::FromAndIntoDiskValue;
use crate::store::profile::manifest::ProfileManifest;
use crate::store::profile::profile::PaginatedProfile;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::store::profile::{DeviceConfig, get_profile_entries, profile_base_path};
use anyhow::{Context, Result};
use log::{info, warn};
use uuid::Uuid;

/// Fixed, arbitrary namespace used to deterministically derive a profile's new UUID from its
/// legacy `device/id` string. This makes the sweep safe to interrupt and re-run: the same legacy
/// profile always maps to the same UUID, so "does profiles_v2 already have this?" is a plain
/// existence check rather than needing a separate progress log.
const LEGACY_MIGRATION_NAMESPACE: Uuid = Uuid::NAMESPACE_OID;
fn derive_profile_uuid(device: &str, id: &str) -> Uuid {
	Uuid::new_v5(&LEGACY_MIGRATION_NAMESPACE, format!("{device}/{id}").as_bytes())
}

/// Walk every device directory under `profiles/` and migrate any legacy profile that doesn't
/// already have a corresponding entry under `profiles_v2/`. Safe to call on every startup:
/// already-migrated profiles are skipped, and a failure on one profile doesn't block the rest.
pub fn migrate_legacy_profiles() -> Result<()> {
	let profiles_root = config_dir().join("profiles");
	if !profiles_root.exists() {
		// Nothing has ever been saved in the legacy format.
		return Ok(());
	}

	// Scan everything before changing anything on disk: renaming a file would break any symlinks to it.
	let mut devices = vec![];
	let mut groups: BTreeMap<PathBuf, Vec<LegacyProfile>> = BTreeMap::new();

	for entry in fs::read_dir(&profiles_root)?.flatten() {
		// Top-level *files* here are DeviceConfig (`<device>.json`, selected-profile tracking),
		// not profile data - only directories (or symlinks to them) hold actual profiles.
		if !entry.path().is_dir() {
			continue;
		}

		let device = entry.file_name().to_string_lossy().into_owned();
		let ids = match find_legacy_profile_ids(&entry.path()) {
			Ok(ids) => ids,
			Err(e) => {
				warn!("Failed to scan legacy profiles for device '{device}': {e}");
				continue;
			}
		};

		for id in ids {
			let path = legacy_profile_path(&profiles_root, &device, &id);
			match fs::canonicalize(&path) {
				Ok(canonical) => groups.entry(canonical).or_default().push(LegacyProfile { device: device.clone(), id, path }),
				Err(e) => warn!("Failed to resolve legacy profile '{id}' for device '{device}': {e}"),
			}
		}
		devices.push(device);
	}

	let canonical_root = fs::canonicalize(&profiles_root)?;
	for (canonical, group) in groups {
		if let Err(e) = migrate_profile_group(&canonical_root, &canonical, group) {
			warn!("Failed to migrate legacy profile '{}': {e}", canonical.display());
		}
	}

	// Device configs may be symlinks to each other too, so only move them once all of them are read.
	let migrated_configs = devices.iter().filter_map(|device| migrate_device_selection(&profiles_root, device)).collect::<Vec<_>>();
	for path in migrated_configs {
		let _ = backup_legacy_file(&path);
	}

	if let Err(e) = migrate_application_profiles() {
		warn!("Failed to migrate application profiles: {e}");
	}

	Ok(())
}

/// Converts profile names in `applications.json` to profile UUIDs. Values that are already UUIDs are kept.
fn migrate_application_profiles() -> Result<()> {
	let path = config_dir().join("applications.json");
	if !path.exists() {
		return Ok(());
	}

	let mut value: HashMap<String, HashMap<String, String>> = serde_json::from_slice(&fs::read(&path)?)?;
	let mut changed = false;
	for devices in value.values_mut() {
		devices.retain(|device, profile| {
			if Uuid::parse_str(profile).is_ok() {
				return true;
			}
			changed = true;
			let Some(uuid) = find_migrated_profile(device, profile) else {
				warn!("Profile '{profile}' for device '{device}' did not migrate; removing it from application profiles");
				return false;
			};
			*profile = uuid.to_string();
			true
		});
	}

	if changed {
		fs::copy(&path, path.with_extension("json.migrated"))?;
		fs::write(&path, serde_json::to_string_pretty(&value)?)?;
	}
	Ok(())
}

/// A legacy profile as seen by a device. Several of these may be the same file because of symlinks.
struct LegacyProfile {
	device: String,
	id: String,
	path: PathBuf,
}

/// Migrates one legacy file along with everything that is a symlink to it. The file is converted once,
/// for its owner. Other devices using it under the same name are linked to the owner's new profile.
/// The legacy files are only moved out of the way once every device has its profile.
fn migrate_profile_group(canonical_root: &Path, canonical: &Path, mut group: Vec<LegacyProfile>) -> Result<()> {
	// The owner is the profile that isn't reached through a symlink. There is none if the file is outside
	// of the profiles directory, in which case the first one is used.
	group.sort_by(|a, b| (&a.device, &a.id).cmp(&(&b.device, &b.id)));
	let owner_index = group.iter().position(|p| legacy_profile_path(canonical_root, &p.device, &p.id) == canonical).unwrap_or(0);
	let owner = group.remove(owner_index);
	let owner_uuid = derive_profile_uuid(&owner.device, &owner.id);

	let mut changed = false;
	if !ProfileManifest::exists(&owner.device, owner_uuid) {
		convert_profile(&owner.path, &owner.device, &owner.id)?;
		changed = true;
	}

	let mut result = Ok(());
	for alias in &group {
		let same_name = alias.device != owner.device && alias.id == owner.id;
		if ProfileManifest::exists(&alias.device, derive_profile_uuid(&alias.device, &alias.id)) || (same_name && ProfileManifest::exists(&alias.device, owner_uuid)) {
			// Already converted or linked on a previous run.
			continue;
		}

		// The name is part of the shared profile, so a profile that has a different name can't be shared.
		let linked = same_name
			&& match link_profile(&owner.device, &alias.device, owner_uuid) {
				Ok(()) => true,
				Err(e) => {
					warn!("Failed to link profile '{}' for device '{}': {e}", alias.id, alias.device);
					false
				}
			};
		if !linked {
			warn!(
				"Profile '{}' for device '{}' is no longer shared with '{}'; migrating it as a copy",
				alias.id, alias.device, owner.device
			);
			if let Err(e) = convert_profile(&owner.path, &alias.device, &alias.id) {
				result = result.and(Err(e.context(format!("device '{}'", alias.device))));
				continue;
			}
		}
		changed = true;
	}
	result?;

	if changed {
		// Several paths may lead to the same directory entry through symlinked directories.
		let mut entries = BTreeSet::new();
		for profile in group.iter().chain(std::iter::once(&owner)) {
			let parent = profile.path.parent().context("profile has no parent directory")?;
			let name = profile.path.file_name().context("profile has no file name")?;
			entries.insert(fs::canonicalize(parent)?.join(name));
		}
		// Files outside of the profiles directory aren't ours to move.
		for entry in entries.iter().filter(|e| e.starts_with(canonical_root)) {
			backup_legacy_file(entry)?;
		}
	}

	Ok(())
}

/// Converts the legacy file at `path` to a new profile for `device` with the name `id`.
fn convert_profile(path: &Path, device: &str, id: &str) -> Result<()> {
	let uuid = derive_profile_uuid(device, id);
	let mut profile = PaginatedProfile::try_from_legacy(device, uuid, load_legacy_profile(path)?)?;
	profile.name = id.to_owned();
	profile.save()?;

	info!("Migrated legacy profile '{id}' for device '{device}' -> {uuid}");
	Ok(())
}

/// Shares a migrated profile with another device. The directory has to keep the profile's UUID, as that is
/// also stored in its manifest.
fn link_profile(owner: &str, device: &str, uuid: Uuid) -> Result<()> {
	let device_dir = profile_base_path().join(device);
	fs::create_dir_all(&device_dir)?;

	let target = Path::new("..").join(owner).join(uuid.to_string());
	let link = device_dir.join(uuid.to_string());
	#[cfg(unix)]
	std::os::unix::fs::symlink(target, link)?;
	#[cfg(windows)]
	std::os::windows::fs::symlink_dir(target, link)?;

	info!("Linked profile {uuid} of device '{owner}' to device '{device}'");
	Ok(())
}

/// Finds the migrated profile for a legacy profile name. Shared profiles have the UUID of their owner, so
/// those are found by name.
fn find_migrated_profile(device: &str, id: &str) -> Option<Uuid> {
	let uuid = derive_profile_uuid(device, id);
	if ProfileManifest::exists(device, uuid) {
		return Some(uuid);
	}
	get_profile_entries(device).into_iter().find(|e| e.name == id).map(|e| e.id)
}

/// Carries a device's legacy selected-profile preference forward, if it had one and that
/// profile actually migrated successfully. Safe to call even if there's no legacy config at
/// all - it's a no-op in that case, leaving the "no selection yet" resolution (still TODO) to
/// handle it later. Returns the legacy config's path if it's no longer needed.
fn migrate_device_selection(profiles_root: &Path, device: &str) -> Option<PathBuf> {
	let config_path = profiles_root.join(format!("{device}.json"));

	let Ok(contents) = fs::read(&config_path) else { return None };
	let Ok(value) = serde_json::from_slice::<serde_json::Value>(&contents) else {
		warn!("Legacy device config for '{device}' is not valid JSON, leaving unmigrated");
		return None;
	};
	let legacy_id = value.get("selected_profile").and_then(|v| v.as_str())?;

	let Some(uuid) = find_migrated_profile(device, legacy_id) else {
		warn!("Selected profile '{legacy_id}' for device '{device}' did not migrate; leaving selection unresolved");
		return None;
	};

	if let Err(e) = (DeviceConfig {
		device: device.to_owned(),
		selected_profile: uuid,
	})
	.save()
	{
		warn!("Failed to persist migrated device selection for '{device}': {e}");
		return None;
	}
	Some(config_path)
}

/// Read + parse a legacy profile file directly (rather than going through `Store::new`, which
/// silently falls back to a default on any read/parse failure - not what we want here, since we
/// need to be able to tell "genuinely failed" apart from "loaded fine").
fn load_legacy_profile(path: &Path) -> Result<Profile> {
	let contents = fs::read(path)?;
	let value: serde_json::Value = serde_json::from_slice(&contents)?;
	let profile = Profile::from_value(value, path)?;
	Ok(profile)
}

fn legacy_profile_path(profiles_root: &Path, device: &str, id: &str) -> PathBuf {
	let mut path = profiles_root.join(device);
	path.extend(format!("{id}.json").split('/'));
	path
}

/// Move the legacy file out of the way rather than deleting it outright - cheap insurance for
/// the first release this ships in. Once you're confident every install has gone through the
/// sweep, this can be swapped for a straight `fs::remove_file`.
fn backup_legacy_file(path: &Path) -> Result<()> {
	// Symlinks are moved themselves, even if their target has been moved already.
	if fs::symlink_metadata(path).is_ok() {
		fs::rename(path, path.with_extension("json.migrated"))?;
	}
	// these were only ever fallbacks for `Store`'s own crash-safety; once migrated, they're
	// noise rather than useful backups in their own right.
	let _ = fs::remove_file(path.with_extension("json.bak"));
	let _ = fs::remove_file(path.with_extension("json.temp"));
	Ok(())
}

/// Mirrors `store::profiles::get_device_profiles`'s file-suffix logic, but scoped to a single
/// already-confirmed-existing device directory, with no `create_dir_all` side effect and no
/// "push a fallback 'Default' id if nothing's there" behaviour - both of which would be wrong
/// for a migration pass over what's genuinely on disk.
fn find_legacy_profile_ids(device_dir: &Path) -> Result<Vec<String>> {
	fn strip_known_suffix(name: &str) -> Option<&str> {
		name.strip_suffix(".json").or_else(|| name.strip_suffix(".json.bak")).or_else(|| name.strip_suffix(".json.temp"))
	}

	let mut ids = vec![];

	for entry in fs::read_dir(device_dir)?.flatten() {
		let path = entry.path();
		let name = entry.file_name().to_string_lossy().into_owned();

		if path.is_file() {
			if let Some(id) = strip_known_suffix(&name) {
				ids.push(id.to_owned());
			}
		} else if path.is_dir() {
			// One level of folder nesting, matching the "folder/name" convention ProfileManager
			// already uses.
			for subentry in fs::read_dir(entry.path())?.flatten() {
				if !subentry.path().is_file() {
					continue;
				}
				let sub_name = subentry.file_name().to_string_lossy().into_owned();
				if let Some(id) = strip_known_suffix(&sub_name) {
					ids.push(format!("{name}/{id}"));
				}
			}
		}
	}

	// .json / .json.bak / .json.temp for the same profile would otherwise appear as duplicate
	// entries.
	ids.sort();
	ids.dedup();

	Ok(ids)
}
