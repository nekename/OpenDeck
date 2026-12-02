use crate::shared;
use crate::shared::ActionInstance;
use crate::store::profile::manifest::ProfileManifest;
use crate::store::profile::page::Page;
use crate::store::profile::profile_base_path;
use anyhow::Result;
use log::info;
use std::fs;
use uuid::Uuid;

// This is the 'full' profile object after we've pulled all the parts from disk
#[derive(Clone)]
pub struct VisibleSlot {
	pub controller: String,
	pub position: usize,
	pub instance: Option<ActionInstance>,
}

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

		// First, load out the pinned page. Older pinned pages were saved without the layer in
		// their contexts, so mark it now; the next save writes the distinct contexts.
		profile.pinned = Page::load_from(&device, manifest.id, manifest.pinned)?;
		profile.pinned.mark_pinned();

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

	/// The slot an input should use: an action on the current page takes priority, but if the
	/// page leaves the slot empty, the pinned action showing through in that slot receives it.
	pub fn get_slot(&self, controller: &str, position: usize) -> Option<&Option<ActionInstance>> {
		match self.pages[self.current].slot(controller, position) {
			Some(slot) if slot.is_some() => Some(slot),
			_ => self.pinned.slot(controller, position),
		}
	}

	pub fn get_slot_mut(&mut self, controller: &str, position: usize) -> Option<&mut Option<ActionInstance>> {
		// Work out which page owns the slot before taking a mutable borrow of either one.
		let on_current_page = self.pages[self.current].slot(controller, position).is_some_and(Option::is_some);

		if on_current_page {
			self.pages[self.current].slot_mut(controller, position)
		} else {
			self.pinned.slot_mut(controller, position)
		}
	}

	/// The slot an action should be unpinned into: its old position when that is free, otherwise
	/// the first empty slot for the controller. Relocating preserves the page action in the old
	/// slot instead of overwriting it.
	pub fn empty_page_slot(&self, controller: &str, preferred: usize) -> Option<usize> {
		if self.page_slot(false, controller, preferred).is_some_and(|slot| slot.is_none()) {
			return Some(preferred);
		}

		let count = self.pages[self.current].slot_count(controller);
		(0..count).find(|position| self.page_slot(false, controller, *position).is_some_and(|slot| slot.is_none()))
	}

	/// A slot on a specific layer, used when editing: `pinned` selects the pinned page.
	pub fn page_slot(&self, pinned: bool, controller: &str, position: usize) -> Option<&Option<ActionInstance>> {
		if pinned {
			self.pinned.slot(controller, position)
		} else {
			self.pages[self.current].slot(controller, position)
		}
	}

	pub fn page_slot_mut(&mut self, pinned: bool, controller: &str, position: usize) -> Option<&mut Option<ActionInstance>> {
		if pinned {
			self.pinned.slot_mut(controller, position)
		} else {
			self.pages[self.current].slot_mut(controller, position)
		}
	}

	pub fn slot_count(&self, page: usize, controller: &str) -> usize {
		self.pages[page].slot_count(controller).max(self.pinned.slot_count(controller))
	}

	/// Every action that is visible when `page` is showing: the page's own actions, plus any
	/// pinned action in a slot the page leaves empty.
	pub fn visible_actions(&self, page: usize) -> Vec<&ActionInstance> {
		let mut actions = Vec::new();

		for controller in ["Keypad", "Encoder", "Infobar"] {
			for position in 0..self.slot_count(page, controller) {
				let on_page = self.pages[page].slot(controller, position).and_then(|slot| slot.as_ref());
				if let Some(instance) = on_page.or_else(|| self.pinned.slot(controller, position).and_then(|slot| slot.as_ref())) {
					actions.push(instance);
				}
			}
		}

		actions
	}

	pub fn active_actions(&self) -> Vec<&ActionInstance> {
		self.visible_actions(self.current)
	}

	/// A snapshot of what each slot shows, in a stable order, so two pages can be compared
	/// before and after a switch.
	pub fn visible_slots(&self, page: usize) -> Vec<VisibleSlot> {
		let mut slots = Vec::new();

		for controller in ["Keypad", "Encoder", "Infobar"] {
			for position in 0..self.slot_count(page, controller) {
				let on_page = self.pages[page].slot(controller, position).and_then(|slot| slot.as_ref());
				slots.push(VisibleSlot {
					controller: controller.to_owned(),
					position,
					instance: on_page.or_else(|| self.pinned.slot(controller, position).and_then(|slot| slot.as_ref())).cloned(),
				});
			}
		}

		slots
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
