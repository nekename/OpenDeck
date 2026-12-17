pub mod info_param;
pub mod manifest;
mod webserver;

use crate::APP_HANDLE;
use crate::built_info::TARGET;
use crate::shared::{CATEGORIES, Category, config_dir, convert_icon, is_flatpak, log_dir};

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, mpsc};
use std::{fs, path};

use tauri::{AppHandle, Manager};

use futures::StreamExt;
use tokio::net::{TcpListener, TcpStream};

use anyhow::anyhow;
use log::{error, warn};
use tokio::sync::{Mutex, RwLock};

pub enum PluginChildType {
	Wine,
	Native,
	Node,
}

enum PluginInstance {
	Webview,
	Wine(Child),
	Native(Child),
	Node(Child),
}

pub static DEVICE_NAMESPACES: LazyLock<RwLock<HashMap<String, String>>> = LazyLock::new(|| RwLock::new(HashMap::new()));
static INSTANCES: LazyLock<Mutex<HashMap<String, PluginInstance>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub static PORT_BASE: LazyLock<u16> = LazyLock::new(|| {
	let mut base = 57116;
	loop {
		let websocket_result = std::net::TcpListener::bind(format!("127.0.0.1:{}", base));
		let webserver_result = std::net::TcpListener::bind(format!("127.0.0.1:{}", base + 2));
		if websocket_result.is_ok() && webserver_result.is_ok() {
			log::debug!("Using ports {} and {}", base, base + 2);
			break;
		}
		base += 1;
	}
	base
});

/// Attach a kernel-enforced "die when parent dies" signal to a plugin child process.
#[cfg(target_os = "linux")]
fn attach_parent_death_signal(command: &mut Command) {
	use std::os::unix::process::CommandExt;
	// SAFETY: `libc::prctl` is async-signal-safe.
	unsafe {
		command.pre_exec(move || {
			if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) != 0 {
				return Err(std::io::Error::last_os_error());
			}
			Ok(())
		});
	}
}

/// Argument that makes OpenDeck act as the FreeBSD parent-death trampoline; see [`run_parent_death_trampoline`].
#[cfg(target_os = "freebsd")]
const PARENT_DEATH_TRAMPOLINE_ARG: &str = "--opendeck-exec-with-parent-death-signal";

/// Create the command used to start a plugin process.
///
/// On FreeBSD, a `pre_exec` hook makes Rust's standard library use `fork()` instead of `posix_spawn()`, and forking
/// OpenDeck's many threads can deadlock in libc's allocator (`_malloc_prefork`). Instead, OpenDeck starts each plugin
/// through itself: the new process sets the parent-death signal, then executes the plugin in place.
fn plugin_command<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
	#[cfg(target_os = "freebsd")]
	match tauri::utils::platform::current_exe() {
		Ok(exe) => {
			let mut command = Command::new(exe);
			command.arg(PARENT_DEATH_TRAMPOLINE_ARG).arg(std::process::id().to_string()).arg(program);
			return command;
		}
		Err(error) => warn!("Unable to locate own executable, plugin will not be terminated if OpenDeck exits unexpectedly: {error}"),
	}
	Command::new(program)
}

/// If OpenDeck was started by [`plugin_command`] on FreeBSD, set a parent-death signal of SIGTERM and execute the plugin
/// in place. `PROC_PDEATHSIG_CTL` is preserved across `execve`, and the plugin keeps OpenDeck as its parent.
/// Exits instead if the OpenDeck that started it is no longer the parent. Never returns in either case.
#[cfg(target_os = "freebsd")]
pub fn run_parent_death_trampoline() {
	use std::os::unix::process::CommandExt;

	let mut args = std::env::args_os();
	if args.nth(1).as_deref() != Some(std::ffi::OsStr::new(PARENT_DEATH_TRAMPOLINE_ARG)) {
		return;
	}
	let (Some(parent), Some(program)) = (args.next().and_then(|pid| pid.to_str()?.parse::<libc::pid_t>().ok()), args.next()) else {
		eprintln!("{PARENT_DEATH_TRAMPOLINE_ARG}: expected a parent PID and a program");
		std::process::exit(127);
	};

	let mut signal: libc::c_int = libc::SIGTERM;
	// SAFETY: PROC_PDEATHSIG_CTL with P_PID 0 applies to the calling process and reads a c_int.
	if unsafe { libc::procctl(libc::P_PID, 0, libc::PROC_PDEATHSIG_CTL, (&raw mut signal).cast()) } != 0 {
		eprintln!("{PARENT_DEATH_TRAMPOLINE_ARG}: failed to set parent death signal: {}", std::io::Error::last_os_error());
	}
	// The parent may have exited before the signal was armed, leaving this process with init or a reaper as its parent.
	// SAFETY: getppid has no preconditions.
	if unsafe { libc::getppid() } != parent {
		std::process::exit(0);
	}

	let error = Command::new(&program).args(args).exec();
	eprintln!("{PARENT_DEATH_TRAMPOLINE_ARG}: failed to execute {}: {error}", program.to_string_lossy());
	std::process::exit(127);
}

/// Whether Linux binaries can be executed through FreeBSD's Linux binary compatibility layer (linux(4)).
#[cfg(target_os = "freebsd")]
fn linux_compat_available() -> bool {
	let mut value = [0u8; 32];
	let mut len = value.len();
	// SAFETY: the name is a valid C string, and `value`/`len` describe a writable buffer of `len` bytes.
	unsafe { libc::sysctlbyname(c"compat.linux.osrelease".as_ptr(), value.as_mut_ptr().cast(), &raw mut len, std::ptr::null(), 0) == 0 }
}

pub type SpawnRequest = Box<dyn FnOnce() -> Result<(String, PluginChildType, Command), anyhow::Error> + Send>;

/// Initialise a plugin from a given directory.
pub async fn initialise_plugin(path: path::PathBuf, spawner_tx: mpsc::Sender<SpawnRequest>) -> anyhow::Result<()> {
	let plugin_uuid = path.file_name().unwrap().to_str().unwrap().to_owned();
	let plugin_uuid_2 = plugin_uuid.clone();

	let mut manifest = manifest::read_manifest(&path)?;

	if let Some(icon) = manifest.category_icon {
		let category_icon_path = path.join(icon);
		manifest.category_icon = Some(convert_icon(category_icon_path.to_string_lossy().to_string()));
	}

	for action in &mut manifest.actions {
		plugin_uuid.clone_into(&mut action.plugin);

		let action_icon_path = path.join(action.icon.clone());
		action.icon = convert_icon(action_icon_path.to_str().unwrap().to_owned());

		if !action.property_inspector.is_empty() {
			action.property_inspector = path.join(&action.property_inspector).to_string_lossy().to_string();
		} else if let Some(ref property_inspector) = manifest.property_inspector_path {
			action.property_inspector = path.join(property_inspector).to_string_lossy().to_string();
		}

		if let Some(encoder) = &mut action.encoder {
			if !encoder.icon.is_empty() {
				let encoder_icon_path = path.join(encoder.icon.clone());
				encoder.icon = convert_icon(encoder_icon_path.to_str().unwrap().to_owned());
			}

			if !encoder.background.is_empty() {
				let encoder_background_path = path.join(encoder.background.clone());
				encoder.background = convert_icon(encoder_background_path.to_str().unwrap().to_owned());
			}
		}

		for state in &mut action.states {
			if state.image == "actionDefaultImage" {
				state.image.clone_from(&action.icon);
			} else {
				let state_icon = path.join(state.image.clone());
				state.image = convert_icon(state_icon.to_str().unwrap().to_owned());
			}

			match state.family.clone().to_lowercase().trim() {
				"arial" => "Liberation Sans",
				"arial black" => "Archivo Black",
				"comic sans ms" => "Comic Neue",
				"courier" | "Courier New" => "Courier Prime",
				"georgia" => "Tinos",
				"impact" => "Anton",
				"microsoft sans serif" | "Times New Roman" => "Liberation Serif",
				"tahoma" | "Verdana" => "Open Sans",
				"trebuchet ms" => "Fira Sans",
				_ => continue,
			}
			.clone_into(&mut state.family);
		}
	}

	{
		let mut categories = CATEGORIES.write().await;
		if let Some(category) = categories.get_mut(&manifest.category) {
			for action in manifest.actions {
				if let Some(index) = category.actions.iter().position(|v| v.uuid == action.uuid) {
					category.actions.remove(index);
				}
				category.actions.push(action);
			}
		} else {
			let mut category: Category = Category {
				icon: manifest.category_icon,
				actions: vec![],
			};
			for action in manifest.actions {
				category.actions.push(action);
			}
			if !category.actions.is_empty() {
				categories.insert(manifest.category, category);
			}
		}
	}

	if let Some(namespace) = manifest.device_namespace {
		DEVICE_NAMESPACES.write().await.insert(namespace, plugin_uuid.to_owned());
	}

	#[cfg(target_os = "windows")]
	let platform = "windows";
	#[cfg(target_os = "macos")]
	let platform = "mac";
	#[cfg(target_os = "linux")]
	let platform = "linux";
	#[cfg(target_os = "freebsd")]
	let platform = "freebsd";

	// On FreeBSD, run plugins that have a Linux build but no FreeBSD build through the Linux binary compatibility layer.
	// This takes priority over running a Windows build through Wine.
	#[cfg(target_os = "freebsd")]
	let linux_code_path = if !manifest.os.iter().any(|os| os.platform == platform) && manifest.os.iter().any(|os| os.platform == "linux") && linux_compat_available() {
		let linux_target = TARGET.replace("unknown-freebsd", "unknown-linux-gnu");
		manifest
			.code_paths
			.as_ref()
			.and_then(|p| p.get(&linux_target).cloned())
			.or_else(|| manifest.code_path_linux.clone())
			.or_else(|| manifest.code_path.clone())
	} else {
		None
	};

	let mut code_path = manifest.code_path;
	let mut use_wine = false;
	let mut supported = false;

	// Determine the method used to run the plugin based on its supported operating systems and the current operating system.
	for os in manifest.os {
		if os.platform == platform {
			#[cfg(target_os = "windows")]
			if manifest.code_path_windows.is_some() {
				code_path = manifest.code_path_windows.clone();
			}
			#[cfg(target_os = "macos")]
			if manifest.code_path_macos.is_some() {
				code_path = manifest.code_path_macos;
			}
			#[cfg(target_os = "linux")]
			if manifest.code_path_linux.is_some() {
				code_path = manifest.code_path_linux;
			}
			code_path = manifest.code_paths.and_then(|p| p.get(TARGET).cloned()).or(code_path);

			use_wine = false;

			supported = true;
			break;
		} else if os.platform == "windows" {
			use_wine = true;
			supported = true;
		}
	}

	#[cfg(target_os = "freebsd")]
	if linux_code_path.is_some() {
		code_path = linux_code_path;
		use_wine = false;
		supported = true;
	}

	if code_path.is_none() && use_wine {
		code_path = manifest.code_path_windows;
	}

	if !supported || code_path.is_none() {
		return Err(anyhow!("unsupported on platform {}", platform));
	}

	let code_path = code_path.unwrap();
	let args = [
		"-port".to_owned(),
		PORT_BASE.to_string(),
		"-pluginUUID".to_owned(),
		plugin_uuid.clone(),
		"-registerEvent".to_owned(),
		"registerPlugin".to_owned(),
		"-info".to_owned(),
	];

	if code_path.to_lowercase().ends_with(".html") || code_path.to_lowercase().ends_with(".htm") || code_path.to_lowercase().ends_with(".xhtml") {
		let url = format!("http://127.0.0.1:{}/", *PORT_BASE + 2) + path.join(code_path).to_str().unwrap();
		let window = tauri::WebviewWindowBuilder::new(APP_HANDLE.get().unwrap(), plugin_uuid.replace('.', "_"), tauri::WebviewUrl::External(url.parse()?))
			.title(manifest.name)
			.visible(false)
			.build()?;

		if fs::exists(path.join("debug")).unwrap_or(false) {
			let _ = window.show();
			window.open_devtools();
		}

		let info = info_param::make_info(plugin_uuid.to_owned(), manifest.version, false).await;
		window.eval(format!(
			r#"const opendeckInit = () => {{
				try {{
					if (document.readyState !== "complete") throw new Error("not ready");
					if (typeof connectOpenActionSocket === "function") connectOpenActionSocket({port}, "{uuid}", "{event}", `{info}`);
					else connectElgatoStreamDeckSocket({port}, "{uuid}", "{event}", `{info}`);
				}} catch (e) {{
					setTimeout(opendeckInit, 10);
				}}
			}};
			opendeckInit();
			"#,
			port = *PORT_BASE,
			uuid = plugin_uuid,
			event = "registerPlugin",
			info = serde_json::to_string(&info)?
		))?;

		INSTANCES.lock().await.insert(plugin_uuid, PluginInstance::Webview);
	} else if code_path.to_lowercase().ends_with(".js") || code_path.to_lowercase().ends_with(".mjs") || code_path.to_lowercase().ends_with(".cjs") {
		// Check for Node.js installation and version in one go.
		let command = if is_flatpak() { "flatpak-spawn" } else { "node" };
		let extra_args = if is_flatpak() { vec!["--host", "node"] } else { vec![] };
		let version_output = Command::new(command).args(&extra_args).arg("--version").output();
		if version_output.is_err() || String::from_utf8(version_output.unwrap().stdout).unwrap().trim() < "v20.0.0" {
			return Err(anyhow!("Node.js version 20.0.0 or higher is required"));
		}

		let info = info_param::make_info(plugin_uuid.to_owned(), manifest.version, true).await;
		let log_file = fs::File::create(log_dir().join("plugins").join(format!("{plugin_uuid}.log")))?;

		spawner_tx
			.send(Box::new(move || {
				let mut command = plugin_command(command);
				command
					.current_dir(path)
					.args(extra_args)
					.arg(code_path)
					.args(args)
					.arg(serde_json::to_string(&info)?)
					.stdout(Stdio::from(log_file.try_clone()?))
					.stderr(Stdio::from(log_file));
				#[cfg(target_os = "linux")]
				attach_parent_death_signal(&mut command);
				#[cfg(target_os = "windows")]
				{
					use std::os::windows::process::CommandExt;
					command.creation_flags(0x08000000);
				}
				Ok((plugin_uuid, PluginChildType::Node, command))
			}))
			.map_err(|e| anyhow!(e.to_string()))?;
	} else if use_wine {
		let command = if is_flatpak() { "flatpak-spawn" } else { "wine" };
		let extra_args = if is_flatpak() { vec!["--host", "wine"] } else { vec![] };
		let result = Command::new(command)
			.args(&extra_args)
			.arg("--version")
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.spawn()
			.and_then(|mut child| child.wait())
			.map(|status| status.success());
		if !matches!(result, Ok(true)) {
			return Err(anyhow!("failed to detect an installation of Wine"));
		}

		let info = info_param::make_info(plugin_uuid.to_owned(), manifest.version, true).await;
		let log_file = fs::File::create(log_dir().join("plugins").join(format!("{plugin_uuid}.log")))?;

		spawner_tx
			.send(Box::new(move || {
				let mut command = plugin_command(command);
				command
					.current_dir(&path)
					.args(extra_args)
					.arg(code_path)
					.args(args)
					.arg(serde_json::to_string(&info)?)
					.stdout(Stdio::from(log_file.try_clone()?))
					.stderr(Stdio::from(log_file));
				if crate::store::get_settings().value.separatewine {
					command.env("WINEPREFIX", path.join("wineprefix").to_string_lossy().to_string());
				} else {
					let _ = fs::remove_dir_all(path.join("wineprefix"));
				}
				#[cfg(target_os = "linux")]
				attach_parent_death_signal(&mut command);
				Ok((plugin_uuid, PluginChildType::Wine, command))
			}))
			.map_err(|e| anyhow!(e.to_string()))?;
	} else {
		let info = info_param::make_info(plugin_uuid.to_owned(), manifest.version, false).await;
		let log_file = fs::File::create(log_dir().join("plugins").join(format!("{plugin_uuid}.log")))?;

		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			let executable_path = path.join(&code_path);
			let permissions = fs::metadata(&executable_path)?.permissions();
			if permissions.mode() & 0o111 == 0 {
				fs::set_permissions(executable_path, fs::Permissions::from_mode(0o755))?;
			}
		}

		spawner_tx
			.send(Box::new(move || {
				let mut command = plugin_command(path.join(code_path));
				command
					.current_dir(path)
					.args(args)
					.arg(serde_json::to_string(&info)?)
					.stdout(Stdio::from(log_file.try_clone()?))
					.stderr(Stdio::from(log_file));
				#[cfg(target_os = "linux")]
				attach_parent_death_signal(&mut command);
				#[cfg(target_os = "windows")]
				{
					use std::os::windows::process::CommandExt;
					command.creation_flags(0x08000000);
				}
				Ok((plugin_uuid, PluginChildType::Native, command))
			}))
			.map_err(|e| anyhow!(e.to_string()))?;
	}

	if let Some(applications) = manifest.applications_to_monitor
		&& let Some(applications) = applications.get(platform)
	{
		crate::application_watcher::start_monitoring(&plugin_uuid_2, applications).await;
	}

	Ok(())
}

pub async fn deactivate_plugin(app: &AppHandle, uuid: &str) -> Result<(), anyhow::Error> {
	{
		let mut namespaces = DEVICE_NAMESPACES.write().await;
		if let Some((namespace, _)) = namespaces.clone().iter().find(|(_, plugin)| uuid == **plugin) {
			namespaces.remove(namespace);
			drop(namespaces);
			let devices = crate::shared::DEVICES.iter().map(|v| v.key().to_owned()).filter(|id| &id[..2] == namespace).collect::<Vec<_>>();
			for device in devices {
				crate::events::inbound::devices::deregister_device("", crate::events::inbound::PayloadEvent { payload: device }).await?;
			}
			crate::events::frontend::update_devices().await;
		}
	}

	crate::application_watcher::stop_monitoring(uuid).await;

	if let Some(instance) = INSTANCES.lock().await.remove(uuid) {
		match instance {
			PluginInstance::Webview => {
				if let Some(window) = app.get_webview_window(&uuid.replace('.', "_")) {
					window.close()?;
					tokio::time::sleep(std::time::Duration::from_millis(10)).await;
				}
			}
			PluginInstance::Node(mut child) | PluginInstance::Wine(mut child) | PluginInstance::Native(mut child) => {
				child.kill()?;
				child.wait()?;
			}
		}
		crate::events::forget_plugin_socket(uuid).await;
		Ok(())
	} else {
		Err(anyhow!("instance of plugin {} not found", uuid))
	}
}

#[cfg(windows)]
pub async fn deactivate_plugins() {
	let uuids = {
		let instances = INSTANCES.lock().await;
		instances.keys().cloned().collect::<Vec<_>>()
	};

	let app = APP_HANDLE.get().unwrap();
	for uuid in uuids {
		let _ = deactivate_plugin(app, &uuid).await;
	}
}

/// Resolve an entry of the plugins directory to the plugin folder it refers to, following a symlink relative to the plugins directory.
/// Returns `Ok(None)` if the entry is not a directory, and an error if it or its symlink target cannot be read.
pub fn resolve_plugin_entry(entry: &path::Path) -> std::io::Result<Option<path::PathBuf>> {
	let path = if fs::symlink_metadata(entry)?.is_symlink() {
		entry.parent().unwrap_or_else(|| path::Path::new(".")).join(fs::read_link(entry)?)
	} else {
		entry.to_owned()
	};
	Ok(fs::metadata(&path)?.is_dir().then_some(path))
}

/// Initialise plugins from the plugins directory.
pub fn initialise_plugins() {
	tokio::spawn(init_websocket_server());
	tokio::spawn(webserver::init_webserver(config_dir()));

	let plugin_dir = config_dir().join("plugins");
	let _ = fs::create_dir_all(&plugin_dir);
	let _ = fs::create_dir_all(log_dir().join("plugins"));

	if let Ok(Ok(entries)) = crate::shared::builtin_plugins_dir(APP_HANDLE.get().unwrap()).map(fs::read_dir) {
		for entry in entries.flatten() {
			if let Err(error) = (|| -> Result<(), anyhow::Error> {
				let builtin_version = semver::Version::parse(&serde_json::from_slice::<manifest::PluginManifest>(&fs::read(entry.path().join("manifest.json"))?)?.version)?;
				let existing_path = plugin_dir.join(entry.file_name());
				if (|| -> Result<(), anyhow::Error> {
					let existing_version = semver::Version::parse(&serde_json::from_slice::<manifest::PluginManifest>(&fs::read(existing_path.join("manifest.json"))?)?.version)?;
					if existing_version < builtin_version {
						Err(anyhow::anyhow!("builtin version is newer than existing version"))
					} else {
						Ok(())
					}
				})()
				.is_err()
				{
					if existing_path.exists() {
						fs::rename(&existing_path, existing_path.with_extension("old"))?;
					}
					if crate::shared::copy_dir(entry.path(), &existing_path).is_err() && existing_path.with_extension("old").exists() {
						fs::rename(existing_path.with_extension("old"), &existing_path)?;
					}
					let _ = fs::remove_dir_all(existing_path.with_extension("old"));
				}
				Ok(())
			})() {
				error!("Failed to upgrade builtin plugin {}: {}", entry.file_name().to_string_lossy(), error);
			}
		}
	}

	let (tx, rx) = mpsc::channel::<SpawnRequest>();
	APP_HANDLE.get().unwrap().manage(tx.clone());

	// Use a dedicated spawner thread so that plugin processes don't die due to PR_SET_PDEATHSIG when the parent Tokio worker exits
	std::thread::spawn(|| {
		for f in rx {
			match f() {
				Ok((plugin_uuid, child_type, mut command)) => match command.spawn() {
					Ok(child) => {
						INSTANCES.blocking_lock().insert(
							plugin_uuid,
							match child_type {
								PluginChildType::Wine => PluginInstance::Wine(child),
								PluginChildType::Native => PluginInstance::Native(child),
								PluginChildType::Node => PluginInstance::Node(child),
							},
						);
					}
					Err(error) => warn!("Failed to initialise plugin {}: {}", plugin_uuid, error),
				},
				Err(error) => warn!("Failed to initialise plugin: {}", error),
			}
		}
	});

	// Iterate through all directory entries in the plugins folder and initialise them as plugins if appropriate
	match fs::read_dir(&plugin_dir) {
		Ok(entries) => {
			for entry in entries {
				match entry.map(|entry| resolve_plugin_entry(&entry.path())) {
					Ok(Ok(Some(path))) => {
						let spawner_tx = tx.clone();
						tokio::spawn(async move {
							if let Err(error) = initialise_plugin(path.clone(), spawner_tx).await {
								warn!("Failed to initialise plugin at {}: {:#}", path.display(), error);
							}
						});
					}
					Ok(Ok(None)) => {}
					Ok(Err(error)) | Err(error) => warn!("Failed to read entry of plugins directory: {}", error),
				}
			}
		}
		Err(error) => error!("Failed to read plugins directory at {}: {}", plugin_dir.display(), error),
	}

	// On macOS, hidden WKWebView windows suspend JavaScript after ~7s.
	// Periodically eval a no-op to keep them alive.
	#[cfg(target_os = "macos")]
	tokio::spawn(async {
		use tauri::Manager;
		let app = APP_HANDLE.get().unwrap();
		loop {
			tokio::time::sleep(std::time::Duration::from_secs(3)).await;
			let instances = INSTANCES.lock().await;
			for (uuid, _) in instances.iter().filter(|(_, instance)| matches!(instance, PluginInstance::Webview)) {
				if let Some(window) = app.get_webview_window(&uuid.replace('.', "_")) {
					let _ = window.eval("void(0);");
				}
			}
		}
	});
}

/// Start the WebSocket server that plugins communicate with.
async fn init_websocket_server() {
	let listener = match TcpListener::bind(format!("127.0.0.1:{}", *PORT_BASE)).await {
		Ok(listener) => listener,
		Err(error) => {
			error!("Failed to bind plugin WebSocket server to socket: {}", error);
			return;
		}
	};

	#[cfg(windows)]
	{
		use std::os::windows::io::AsRawSocket;
		use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

		unsafe { SetHandleInformation(listener.as_raw_socket() as _, HANDLE_FLAG_INHERIT, 0) };
	}

	while let Ok((stream, _)) = listener.accept().await {
		tokio::spawn(accept_connection(stream));
	}
}

/// Handle incoming data from a WebSocket connection.
async fn accept_connection(stream: TcpStream) {
	// Give up on clients that connect but never finish the handshake or never send a first message.
	const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

	let mut socket = match tokio::time::timeout(TIMEOUT, tokio_tungstenite::accept_async(stream)).await {
		Ok(Ok(socket)) => socket,
		Ok(Err(error)) => {
			warn!("Failed to complete WebSocket handshake: {}", error);
			return;
		}
		Err(_) => {
			warn!("Timed out waiting for WebSocket handshake");
			return;
		}
	};

	let Ok(Some(Ok(register_event))) = tokio::time::timeout(TIMEOUT, socket.next()).await else {
		return;
	};
	let Ok(text) = register_event.clone().into_text() else {
		return;
	};
	match serde_json::from_str(&text) {
		Ok(event) => crate::events::register_plugin(event, socket).await,
		Err(_) => {
			let _ = crate::events::inbound::process_incoming_message(Ok(register_event), "", false).await;
		}
	}
}
