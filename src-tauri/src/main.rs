// Prevents additional console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod application_watcher;
mod device_sleep;
mod elgato;
mod encoder_layouts;
mod events;
mod plugins;
mod power_events;
mod shared;
mod store;
mod zip_extract;

mod built_info {
	include!(concat!(env!("OUT_DIR"), "/built.rs"));
}

use events::frontend;
use shared::PRODUCT_NAME;

use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tauri::{
	AppHandle, Emitter, Builder, Manager, WindowEvent,
	menu::{IconMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem},
	tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_log::{Target, TargetKind};

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
// Setup can return before the Aptabase plugin is registered, and flushing an unregistered client panics on exit.
static APTABASE_REGISTERED: AtomicBool = AtomicBool::new(false);
const SAVE_PROBE: Duration = Duration::from_secs(30);

fn show_window(app: &AppHandle) -> Result<(), tauri::Error> {
	#[cfg(target_os = "macos")]
	{
		use tauri::ActivationPolicy;
		let _ = app.set_activation_policy(ActivationPolicy::Regular);
	}

	let window = app.get_webview_window("main").ok_or_else(|| tauri::Error::WebviewNotFound)?;
	window.show().and_then(|_| window.set_focus())
}

fn hide_window(app: &AppHandle) -> Result<(), tauri::Error> {
	let window = app.get_webview_window("main").ok_or_else(|| tauri::Error::WebviewNotFound)?;
	window.hide()?;

	#[cfg(target_os = "macos")]
	{
		use tauri::ActivationPolicy;
		let _ = app.set_activation_policy(ActivationPolicy::Accessory);
	}

	Ok(())
}

#[tokio::main]
async fn main() {
	log_panics::init();
	let _ = fix_path_env::fix();

	#[cfg(target_os = "linux")]
	// SAFETY: std::env::set_var can cause race conditions in multithreaded contexts. We have not spawned any other threads at this point.
	unsafe {
		std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
		std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
	}

	let app = match Builder::default()
		.invoke_handler(tauri::generate_handler![
			frontend::restart,
			frontend::get_devices,
			frontend::read_image_file,
			frontend::get_port_base,
			frontend::get_categories,
			frontend::get_localisations,
			frontend::get_applications,
			frontend::set_application_manager_open,
			frontend::get_application_profiles,
			frontend::set_application_profiles,
			frontend::get_fonts,
			frontend::instances::create_instance,
			frontend::instances::move_instance,
			frontend::instances::remove_instance,
			frontend::instances::set_state,
			frontend::instances::set_child_delay,
			frontend::instances::update_image,
			frontend::instances::trigger_virtual_press,
			frontend::profiles::get_profiles,
			frontend::profiles::get_selected_profile,
			frontend::profiles::set_selected_profile,
			frontend::profiles::delete_profile,
			frontend::profiles::rename_profile,
			frontend::property_inspector::make_info,
			frontend::property_inspector::switch_property_inspector,
			frontend::property_inspector::open_url,
			frontend::windows::open_second_window,
			frontend::windows::toggle_second_window,
			frontend::windows::close_second_window,
			frontend::windows::set_clipboard,
			frontend::windows::get_clipboard,
			frontend::plugins::list_plugins,
			frontend::plugins::install_plugin,
			frontend::plugins::remove_plugin,
			frontend::plugins::reload_plugin,
			frontend::plugins::show_settings_interface,
			frontend::settings::get_settings,
			frontend::settings::set_settings,
			frontend::settings::open_config_directory,
			frontend::settings::open_log_directory,
			frontend::settings::get_build_info,
			frontend::settings::backup_config_directory,
			frontend::settings::restore_config_directory,
		])
		.setup(|app| {
			APP_HANDLE.set(app.handle().clone()).unwrap();


			#[cfg(windows)]
			if !std::env::args().any(|v| v == "--hide") {
				let _ = app.get_webview_window("main").unwrap().show();
			}
			#[cfg(not(windows))]
			if std::env::args().any(|v| v == "--hide") {
				let _ = hide_window(app.handle());
			}

			// WebKitGTK under-accounts SVG images in its memory cache, so drawing many unique SVG key images grows
			// the web process by up to ~1 GB before the cache is pruned (https://bugs.webkit.org/show_bug.cgi?id=333413).
			// The DocumentViewer cache model keeps no unused ("dead") resources in the memory cache, which keeps the
			// web process flat; images that are no longer in use are simply loaded and decoded again when needed.
			#[cfg(target_os = "linux")]
			if let Some(window) = app.get_webview_window("main") {
				let _ = window.with_webview(|webview| {
					use webkit2gtk::{CacheModel, WebContextExt, WebViewExt};
					if let Some(context) = webview.inner().context() {
						context.set_cache_model(CacheModel::DocumentViewer);
					}
				});
			}

			let old = app.path().config_dir().unwrap().join("com.amansprojects.opendeck");
			if old.exists() {
				let _ = std::fs::rename(old, app.path().app_config_dir().unwrap());
			}

			let mut settings = store::get_settings();
			use std::cmp::Ordering;
			use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
			let current_version = semver::Version::parse(built_info::PKG_VERSION)?;
			let settings_version = semver::Version::parse(&settings.value.version).unwrap_or_else(|error| {
				log::warn!("Failed to parse version {} from settings: {error}", settings.value.version);
				semver::Version::new(0, 0, 0)
			});
			let cmp = (current_version.major, current_version.minor).cmp(&(settings_version.major, settings_version.minor));
			match cmp {
				Ordering::Less => {
					app.get_webview_window("main").unwrap().close().unwrap();
					app.dialog()
						.message(format!(
							"A newer version of {PRODUCT_NAME} created configuration files on this device. This version is v{}; please upgrade to v{} or newer.",
							built_info::PKG_VERSION,
							settings.value.version
						))
						.title(format!("{PRODUCT_NAME} upgrade required"))
						.kind(MessageDialogKind::Error)
						.show(|_| APP_HANDLE.get().unwrap().exit(1));
					return Ok(());
				}
				Ordering::Greater => {
					let old_version = settings.value.version.clone();
					settings.value.version = built_info::PKG_VERSION.to_owned();
					if let Err(error) = settings.save() {
						log::error!("Failed to save settings: {error}");
					}
					if old_version == "0.0.0" {
						app.dialog()
							.message(format!(
								r#"Thanks for installing {PRODUCT_NAME}!
If you have any issues, please reach out on any of the support channels listed on GitHub (and make sure to star the project while you're there!).

Some minimal statistics (such as operating system and plugins installed) will be collected from the next time the app starts.
If you do not wish to support development in this way, please disable statistics in the settings.

Enjoy!"#,
							))
							.title(format!("{PRODUCT_NAME} has successfully been installed"))
							.kind(MessageDialogKind::Info)
							.show(|_| ());
						settings.value.statistics = false;
					} else {
						app.dialog()
							.message(format!(
								r#"{PRODUCT_NAME} has been updated to v{}!
Every update brings features, bug fixes, and other improvements, which I spend my time implementing for free.

If you spent $125 on your hardware, please consider spending $10 on the software that makes it work.
You can donate to support development with just a few clicks on GitHub Sponsors, Ko-fi or Liberapay.
If you have already donated, thank you so much for your support!"#,
								built_info::PKG_VERSION
							))
							.title(format!("{PRODUCT_NAME} has successfully been updated"))
							.kind(MessageDialogKind::Info)
							.show(|_| ());
					}
				}
				_ => {}
			}

			use tauri_plugin_aptabase::{Builder, EventTracker, InitOptions};
			app.handle().plugin(
				Builder::new(if settings.value.statistics { "A-SH-3841489320" } else { "" })
					.with_options(InitOptions {
						host: Some("https://aptabase.amankhanna.me".to_owned()),
						flush_interval: None,
					})
					.build(),
			)?;
			APTABASE_REGISTERED.store(true, std::sync::atomic::Ordering::Relaxed);
			let _ = app.track_event("app_started", None);

			tokio::spawn(async {
				loop {
					elgato::initialise_devices().await;
					tokio::time::sleep(std::time::Duration::from_secs(10)).await;
				}
			});

			tokio::spawn(async {
				loop {
					tokio::time::sleep(SAVE_PROBE).await;
					if let Err(error) = store::profiles::flush_stale_profiles().await {
						log::error!("Failed to flush stale profiles: {error}");
					}
				}
			});

			plugins::initialise_plugins();
			application_watcher::init_application_watcher();
			device_sleep::init_device_sleep();
			power_events::init_power_events();

			let label = IconMenuItemBuilder::with_id("label", PRODUCT_NAME)
				.icon(app.default_window_icon().unwrap().clone())
				.enabled(false)
				.build(app)?;
			let show = MenuItemBuilder::with_id("show", "Show").build(app)?;
			let hide = MenuItemBuilder::with_id("hide", "Hide").build(app)?;
			let restart = MenuItemBuilder::with_id("restart", "Restart").build(app)?;
			let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
			let separator = PredefinedMenuItem::separator(app)?;
			let menu = MenuBuilder::new(app).items(&[&label, &separator, &show, &hide, &separator, &restart, &quit]).build()?;
			let _tray = TrayIconBuilder::with_id("opendeck")
				.menu(&menu)
				.icon(app.default_window_icon().unwrap().clone())
				.show_menu_on_left_click(false)
				.on_tray_icon_event(move |icon, event| {
					if let TrayIconEvent::Click { button, button_state, .. } = event {
						if button != MouseButton::Left || button_state != MouseButtonState::Down {
							return;
						}

						let app_handle = icon.app_handle();
						let window = app_handle.get_webview_window("main").unwrap();
						let _ = if window.is_visible().unwrap_or(false) { hide_window(app_handle) } else { show_window(app_handle) };
					}
				})
				.on_menu_event(move |app, event| {
					let _ = match event.id().as_ref() {
						"show" => show_window(app),
						"hide" => hide_window(app),
						"restart" => shared::restart(app),
						"quit" => {
							app.exit(0);
							Ok(())
						}
						_ => Ok(()),
					};
				})
				.build(app)?;

			#[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
			{
				use tauri_plugin_deep_link::DeepLinkExt;
				let _ = app.deep_link().register_all();
			}

			async fn update() -> Result<(), anyhow::Error> {
				let res = reqwest::Client::new()
					.get("https://api.github.com/repos/nekename/OpenDeck/releases/latest")
					.header("Accept", "application/vnd.github+json")
					.header("User-Agent", "OpenDeck")
					.send()
					.await?
					.json::<serde_json::Value>()
					.await?;
				let Some(tag_name) = res.get("tag_name").and_then(|v| v.as_str()) else {
					return Err(anyhow::anyhow!("no tag name in latest release response"));
				};
				if semver::Version::parse(built_info::PKG_VERSION)?.cmp(&semver::Version::parse(tag_name.get(1..).unwrap_or_default())?) == Ordering::Less {
					let app = APP_HANDLE.get().unwrap();
					app.dialog()
						.message(format!(
							"A new version of {PRODUCT_NAME}, {}, is available.\nUpdate description:\n\n{}",
							tag_name,
							res.get("body").and_then(|v| v.as_str()).unwrap_or("No description").trim()
						))
						.title(format!("{PRODUCT_NAME} update available"))
						.show(|_| ());
				}

				Ok(())
			}

			if settings.value.updatecheck {
				tokio::spawn(async {
					if let Err(error) = update().await {
						log::warn!("Failed to update application: {error}");
					}
				});
			}

			Ok(())
		})
		.plugin(
			tauri_plugin_log::Builder::default()
				.targets([Target::new(TargetKind::LogDir { file_name: None }), Target::new(TargetKind::Stdout)])
				.level(log::LevelFilter::Info)
				.level_for("opendeck", log::LevelFilter::Debug)
				.build(),
		)
		.plugin(tauri_plugin_cors_fetch::init())
		.plugin(
			tauri_plugin_single_instance::Builder::new()
				.callback(|app, args, _| {
					if let Some(pos) = args.iter().position(|x| x.starts_with("openaction://") || x.starts_with("streamdeck://"))
						&& let Ok(url) = reqwest::Url::parse(&args[pos])
						&& let Some(mut path) = url.path_segments()
					{
						if url.host_str() == Some("plugins")
							&& path.next() == Some("message")
							&& let Some(plugin_id) = path.next()
						{
							if !url.query_pairs().any(|(k, v)| k == url.scheme() && v == "hidden") {
								let _ = show_window(app);
							}

							let plugin_id = if url.scheme() == "streamdeck" { format!("{plugin_id}.sdPlugin") } else { plugin_id.to_owned() };
							let url = args[pos].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(async move {
									if let Err(error) = events::outbound::deep_link::did_receive_deep_link(&plugin_id, url).await {
										log::error!("Failed to process deep link for plugin {plugin_id}: {error}");
									}
								});
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--reload-plugin") {
						if args.len() > pos + 1 {
							let app = app.clone();
							let plugin_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(frontend::plugins::reload_plugin(app, plugin_id));
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--sleep-device") {
						if args.len() > pos + 1 {
							let device_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								if let Err(error) = tauri::async_runtime::block_on(device_sleep::sleep_device(device_id)) {
									log::error!("Failed to sleep device: {error}");
								}
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--wake-device") {
						if args.len() > pos + 1 {
							let device_id = args[pos + 1].clone();
							std::thread::spawn(move || {
								if let Err(error) = tauri::async_runtime::block_on(device_sleep::wake_device(&device_id)) {
									log::error!("Failed to wake device: {error}");
								}
							});
						}
					} else if let Some(pos) = args.iter().position(|x| x.to_lowercase().trim() == "--process-message") {
						if args.len() > pos + 1 {
							let message = args[pos + 1].clone();
							std::thread::spawn(move || {
								tauri::async_runtime::block_on(events::inbound::process_incoming_message(Ok(tokio_tungstenite::tungstenite::Message::Text(message.into())), "", true));
							});
						}
					} else {
						let _ = show_window(app);
					}
				})
				.dbus_id("me.amankhanna.opendeck")
				.build(),
		)
		.plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hide"])))
		.plugin(tauri_plugin_dialog::init())
		.plugin(tauri_plugin_deep_link::init())
		.on_window_event(|window, event| {
			if window.label() == frontend::windows::SECONDARY_LABEL {
				if let WindowEvent::Destroyed = event {
					let _ = window.app_handle().emit("second_window", false);
				}
				return;
			}
			if window.label() != "main" {
				return;
			}
			if let WindowEvent::CloseRequested { api, .. } = event {
				if store::get_settings().value.background {
					let _ = hide_window(window.app_handle());
					api.prevent_close();
				} else {
					window.app_handle().exit(0);
				}
			}
		})
		.build(tauri::generate_context!())
	{
		Ok(app) => app,
		Err(error) => panic!("failed to build Tauri application: {}", error),
	};

	app.run(|app, event| {
		if let tauri::RunEvent::Exit = event {
			futures::executor::block_on(tokio::task::unconstrained(async {
				let device_ids = shared::DEVICES.iter().filter(|entry| !entry.id.starts_with("sd-")).map(|entry| entry.id.clone()).collect::<Vec<_>>();
				for id in device_ids {
					let _ = events::outbound::devices::clear_screen(id).await;
				}
			}));

			#[cfg(windows)]
			{
				std::thread::sleep(std::time::Duration::from_millis(750));
				futures::executor::block_on(tokio::task::unconstrained(plugins::deactivate_plugins()));
			}

			let flush_future = store::profiles::flush_stale_profiles();
			match futures::executor::block_on(tokio::task::unconstrained(flush_future)) {
				Ok(_) => log::info!("Successfully flushed all stale profiles on exit"),
				Err(error) => log::error!("Failed to flush stale profiles on exit: {error}"),
			}

			tokio::spawn(elgato::reset_devices());
			if APTABASE_REGISTERED.load(std::sync::atomic::Ordering::Relaxed) {
				use tauri_plugin_aptabase::EventTracker;
				app.flush_events_blocking();
			}
		}
	});
}
