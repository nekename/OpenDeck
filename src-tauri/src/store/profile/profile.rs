use crate::store::profile::manifest::ProfileManifest;
use crate::store::profile::page::Page;
use crate::store::profile::profile_base_path;
use crate::shared;
use anyhow::Result;
use log::info;
use std::fs;
use uuid::Uuid;

// This is the 'full' profile object after we've pulled all the parts from disk
#[derive(Debug, Clone)]
pub struct PaginatedProfile {
	/// The Tracked ID of the Profile
	pub(crate) id: Uuid,

	/// The Device this Profile is associated with
	pub(crate) device: String,

	/// The Name of the Profile
	pub(crate) name: String,

	/// The definition of the pinned page
	pub(crate) pinned: Page,

	/// The index of the current active page
	pub(crate) current: usize,

	/// The list of pages in the Profile
	pub(crate) pages: Vec<Page>,
}

impl PaginatedProfile {
	/// Creates a new profile with a single page attached
	pub(crate) fn new(device: &str, name: &str) -> Self {
		let profile_id = Uuid::new_v4();

		Self {
			device: device.to_string(),
			id: profile_id,
			name: name.to_string(),
			pinned: Page::default_with(device, profile_id),
			current: 0,
			pages: vec![Page::default_with(device, profile_id)],
		}
	}

	pub(crate) fn try_from_manifest(manifest: ProfileManifest) -> anyhow::Result<Self> {
		// Realistically, we need a cleaner way to do this, device shouldn't need to be passed
		// around here, it's just needed for pathing.

		info!("Loading Profile from disk..");
		let device = manifest.device.clone();
		let profile_path = profile_base_path().join(&device).join(manifest.id.to_string());

		// Ok, let's create a profile object, and start assembling it from the parts.
		let mut profile = PaginatedProfile {
			device: manifest.device.clone(),
			id: manifest.id,
			name: manifest.name.clone(),

			pinned: Page::default_with(&device, manifest.id),
			current: 0,
			pages: vec![],
		};

		fs::create_dir_all(profile_path.join("pages"))?;

		// First, load out the pinned page
		profile.pinned = Page::load_from(&device, manifest.id, manifest.pinned)?;

		// Now we need to fill the pages
		for page_id in manifest.pages {
			// Once the page has loaded, force push the internal ID in case of desync / default
			let mut page = Page::load_from(&device, manifest.id, page_id)?;
			page.id = page_id;
			profile.pages.push(page);
		}

		// Point at the page that was active the last time this profile was saved.
		profile.current = profile.pages.iter().position(|page| page.id == manifest.current).unwrap_or(0);

		// If there are no pages loaded, force one into the profile
		if profile.pages.is_empty() {
			profile.add_page();
		}

		Ok(profile)
	}

	pub fn try_from_legacy(device: &str, profile_id: Uuid, value: shared::Profile) -> Result<Self> {
		Ok(Self {
			id: profile_id,
			device: device.to_string(),
			name: value.id.to_string(),
			pinned: Page {
				id: Uuid::new_v4(),
				keys: vec![],
				encoders: vec![],
				infobars: vec![],

				profile_device: device.to_string(),
				profile_id,
				stale: true,
			},
			current: 0,
			pages: vec![Page {
				id: profile_id,
				keys: value.keys,
				encoders: value.sliders,
				infobars: value.infobars,

				profile_device: device.to_string(),
				profile_id,
				stale: true,
			}],
		})
	}

	pub fn save(&self) -> Result<()> {
		// Firstly, Create and Save the main Manifest
		let manifest = ProfileManifest::try_from_profile(self)?;
		manifest.save()?;

		// Next, we need to save the pinned page
		self.pinned.save()?;

		// Then, the rest of the pages
		for page in self.pages.iter() {
			page.save()?;
		}

		Ok(())
	}

	pub fn delete(&self) -> Result<()> {
		let path = profile_base_path().join(&self.device).join(self.id.to_string());

		info!("Deleting Profile: {}", path.display());
		fs::remove_dir_all(path)?;

		Ok(())
	}

	pub fn add_page(&mut self) -> usize {
		let page = Page {
			id: Uuid::new_v4(),
			keys: vec![],
			encoders: vec![],
			infobars: vec![],

			profile_device: self.device.clone(),
			profile_id: self.id,
			stale: false,
		};

		// Save and push
		let _ = page.save();
		self.pages.push(page);

		self.pages.len() - 1
	}

	/// Removes a page and its files. A profile always keeps at least one page.
	pub fn remove_page(&mut self, index: usize) -> Result<()> {
		if self.pages.len() <= 1 {
			anyhow::bail!("A profile must have at least one page");
		}
		if index >= self.pages.len() {
			anyhow::bail!("Page index out of bounds");
		}

		let page = self.pages.remove(index);
		page.delete()?;

		if self.current > index {
			self.current -= 1;
		} else if self.current >= self.pages.len() {
			self.current = self.pages.len() - 1;
		}

		self.save()?;
		Ok(())
	}

	pub fn get_current_page(&self) -> &Page {
		&self.pages[self.current]
	}

	pub fn set_current_page(&mut self, index: usize) -> Result<&Page> {
		if index >= self.pages.len() {
			anyhow::bail!("Page index out of bounds");
		}

		if index != self.current {
			// Persist whatever was on the page we're leaving before switching away.
			let previous = &mut self.pages[self.current];
			previous.save()?;
			previous.stale = false;
			self.current = index;

			// The manifest records the active page, so the choice survives a restart.
			ProfileManifest::try_from_profile(self)?.save()?;
		}

		Ok(&self.pages[self.current])
	}
}
