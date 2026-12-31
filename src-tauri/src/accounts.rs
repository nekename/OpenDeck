use crate::events::outbound::settings as outbound_settings;
use crate::shared::{ActionContext, config_dir};
use crate::store::profiles::{acquire_locks, get_instance};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Write;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Emitter;

const TWITCH_CLIENT_ID: &str = "xo5qihpgz7yjtu8g7e4pbk2pb6a1q7";
const TWITCH_REDIRECT_URI: &str = "http://localhost:29481/auth/callback/twitch";
const TWITCH_SCOPES: &str = "channel:manage:ads channel:manage:broadcast channel:manage:clips channel:edit:commercial channel:manage:extensions channel:manage:guest_star channel:manage:moderators channel:manage:polls channel:manage:predictions channel:manage:raids channel:manage:vips channel:moderate clips:edit moderator:read:automod_settings moderator:manage:automod_settings moderator:manage:chat_messages moderator:read:chat_settings moderator:manage:chat_settings moderator:manage:guest_star moderator:read:shield_mode moderator:manage:shield_mode moderator:manage:shoutouts channel:bot channel:read:polls chat:read chat:edit";

static OAUTH_SERVER_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedAccount {
    pub service: String,
    pub unique_identifier: String,
    pub display_name: String,
    pub token: String,
    pub client_id: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AccountsFile {
    accounts: Vec<LinkedAccount>,
}

fn accounts_file_path() -> std::path::PathBuf {
    config_dir().join("accounts.json")
}

pub fn load_accounts() -> Vec<LinkedAccount> {
    std::fs::read_to_string(accounts_file_path())
    .ok()
    .and_then(|raw| serde_json::from_str::<AccountsFile>(&raw).ok())
    .map(|f| f.accounts)
    .unwrap_or_default()
}

fn save_accounts(accounts: &[LinkedAccount]) -> Result<()> {
    let path = accounts_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_string_pretty(&AccountsFile {
        accounts: accounts.to_vec(),
    })?;
    std::fs::write(path, data)?;
    Ok(())
}

/// Synchronisiert alle Twitch-Accounts in die GlobalSettings des Plugins und benachrichtigt es live.
pub async fn sync_twitch_global_settings(target_plugin_uuid: Option<&str>) -> Result<()> {
    let twitch_accounts: Vec<serde_json::Value> = load_accounts()
    .into_iter()
    .filter(|a| a.service == "twitch")
    .map(|a| {
        json!({
            "uniqueIdentifier": a.unique_identifier,
            "displayName": a.display_name,
            "token": a.token,
            "clientId": a.client_id
        })
    })
    .collect();

    let mut plugin_uuids = vec![
        "com.elgato.twitch.sdPlugin".to_string(),
    ];
    if let Some(uuid) = target_plugin_uuid
        && !plugin_uuids.iter().any(|u| u == uuid)
        {
            plugin_uuids.push(uuid.to_string());
        }

        let settings_dir = config_dir().join("settings");
    tokio::fs::create_dir_all(&settings_dir).await?;

    for uuid in plugin_uuids {
        let file_path = settings_dir.join(format!("{uuid}.json"));
        let mut current: serde_json::Value = tokio::fs::read_to_string(&file_path)
        .await
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

        if let Some(obj) = current.as_object_mut() {
            obj.insert("accounts".to_string(), serde_json::Value::Array(twitch_accounts.clone()));
        }

        let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .open(&file_path)?;
        file.lock()?;
        file.write_all(current.to_string().as_bytes())?;
        file.sync_data()?;
        file.unlock()?;

        let _ = outbound_settings::did_receive_global_settings(&uuid, true).await;
    }

    if let Some(app) = crate::APP_HANDLE.get() {
        let _ = app.emit("accounts_updated", load_accounts());
    }

    Ok(())
}

/// Startet den Twitch-OAuth-Flow (kann aus dem PI via `addAccount` oder aus der Svelte-UI gerufen werden).
pub async fn start_twitch_oauth(target_plugin_uuid: Option<String>) -> Result<()> {
    let encoded_redirect = urlencoding::encode(TWITCH_REDIRECT_URI);
    let encoded_scopes = urlencoding::encode(TWITCH_SCOPES);
    let auth_url = format!(
        concat!(
            "https://",
            "id.twitch.tv",
            "/oauth2/authorize?response_type=token&client_id={}&redirect_uri={}&scope={}&force_verify=true"
        ),
        TWITCH_CLIENT_ID, encoded_redirect, encoded_scopes
    );

    if !OAUTH_SERVER_RUNNING.swap(true, Ordering::SeqCst) {
        tokio::spawn(async move {
            let res = run_oauth_callback_server(target_plugin_uuid).await;
            OAUTH_SERVER_RUNNING.store(false, Ordering::SeqCst);
            if let Err(err) = res {
                log::error!("Twitch OAuth callback server failed: {err}");
            }
        });
    }

    open::that(&auth_url).context("Failed to open browser for Twitch OAuth")?;
    Ok(())
}

async fn run_oauth_callback_server(target_plugin_uuid: Option<String>) -> Result<()> {
    let server = tokio::task::spawn_blocking(|| tiny_http::Server::http("0.0.0.0:29481"))
    .await?
    .map_err(|e| anyhow!("Could not bind 0.0.0.0:29481: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);

    while std::time::Instant::now() < deadline {
        let req = tokio::task::spawn_blocking({
            // tiny_http recv_timeout wartet kurz und blockiert nicht ewig
            let server_ptr = &server as *const tiny_http::Server as usize;
            move || unsafe { &*(server_ptr as *const tiny_http::Server) }.recv_timeout(std::time::Duration::from_millis(500))
        })
        .await??;

        let Some(request) = req else { continue };
        let url = request.url().to_string();

        if url.starts_with("/auth/callback/twitch") {
            // Der Implicit-Flow liefert #access_token=... im URL-Fragment (nur im Browser sichtbar).
            // Diese Seite liest das Fragment aus und schickt es sofort an /auth/token weiter.
            let html = r#"<!doctype html>
            <html><head><meta charset="utf-8"><title>OpenDeck Twitch Auth</title></head>
            <body style="font-family:sans-serif;background:#171717;color:#e5e5e5;display:flex;align-items:center;justify-content:center;height:100vh;">
            <div id="msg">Verbinde Twitch-Account mit OpenDeck...</div>
            <script>
            const hash = new URLSearchParams(window.location.hash.substring(1));
            const token = hash.get('access_token');
            if (token) {
                fetch('/auth/token?access_token=' + encodeURIComponent(token))
                .then(() => {
                document.getElementById('msg').innerText = 'Twitch erfolgreich verbunden! Du kannst dieses Fenster jetzt schließen.';
                setTimeout(() => window.close(), 1200);
        })
        .catch(() => { document.getElementById('msg').innerText = 'Fehler beim Übermitteln des Tokens.'; });
        } else {
            document.getElementById('msg').innerText = 'Kein Access-Token erhalten.';
        }
        </script></body></html>"#;

        let response = tiny_http::Response::from_string(html)
        .with_header(tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap());
        let _ = request.respond(response);
        } else if let Some(query) = url.strip_prefix("/auth/token?") {
            let token = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("access_token="))
            .map(|v| urlencoding::decode(v).unwrap_or_default().into_owned())
            .unwrap_or_default();

            let _ = request.respond(tiny_http::Response::from_string("OK"));

            if !token.is_empty() {
                complete_twitch_login(&token, target_plugin_uuid.as_deref()).await?;
                break;
            }
        } else {
            let _ = request.respond(tiny_http::Response::from_string("Not Found").with_status_code(404));
        }
    }

    Ok(())
}

async fn complete_twitch_login(token: &str, target_plugin_uuid: Option<&str>) -> Result<()> {
    let client = reqwest::Client::new();
    let resp = client
    .get(concat!("https://", "api.twitch.tv", "/helix/users"))
    .header("Client-Id", TWITCH_CLIENT_ID)
    .header("Authorization", format!("Bearer {token}"))
    .send()
    .await?
    .json::<serde_json::Value>()
    .await?;

    let user = resp["data"]
    .as_array()
    .and_then(|arr| arr.first())
    .ok_or_else(|| anyhow!("Twitch /helix/users returned no user: {resp}"))?;

    let unique_identifier = user["id"]
    .as_str()
    .ok_or_else(|| anyhow!("Missing user id"))?
    .to_string();
    let display_name = user["display_name"]
    .as_str()
    .unwrap_or(&unique_identifier)
    .to_string();

    let mut accounts = load_accounts();
    accounts.retain(|a| !(a.service == "twitch" && a.unique_identifier == unique_identifier));
    accounts.push(LinkedAccount {
        service: "twitch".to_string(),
                  unique_identifier,
                  display_name,
                  token: token.to_string(),
                  client_id: TWITCH_CLIENT_ID.to_string(),
    });
    save_accounts(&accounts)?;

    sync_twitch_global_settings(target_plugin_uuid).await?;
    Ok(())
}

/// Wird vom Property Inspector via `{"event": "addAccount", "context": "..."}` aufgerufen.
pub async fn handle_pi_add_account(event: crate::events::inbound::ContextEvent<String>) -> Result<()> {
    let plugin_uuid = if let Ok(ctx) = ActionContext::from_str(&event.context)
    && let Some(instance) = get_instance(&ctx, &acquire_locks().await).await?
    {
        Some(instance.action.plugin.clone())
    } else {
        None
    };

    start_twitch_oauth(plugin_uuid).await
}

#[tauri::command]
pub fn get_accounts() -> Vec<LinkedAccount> {
    load_accounts()
}

#[tauri::command]
pub async fn add_twitch_account() -> Result<(), String> {
    start_twitch_oauth(None).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn remove_account(service: String, unique_identifier: String) -> Result<(), String> {
    let mut accounts = load_accounts();
    accounts.retain(|a| !(a.service == service && a.unique_identifier == unique_identifier));
    save_accounts(&accounts).map_err(|e| e.to_string())?;

    if service == "twitch" {
        sync_twitch_global_settings(None).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}
