pub mod frontend;
pub mod inbound;
pub mod outbound;

use inbound::RegisterEvent;

use std::collections::HashMap;
use std::sync::LazyLock;

use futures::{SinkExt, StreamExt, stream::SplitSink};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, RwLock};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

type Sockets = LazyLock<Mutex<HashMap<String, SplitSink<WebSocketStream<TcpStream>, Message>>>>;
static PLUGIN_SOCKETS: Sockets = LazyLock::new(|| Mutex::new(HashMap::new()));
static PROPERTY_INSPECTOR_SOCKETS: Sockets = LazyLock::new(|| Mutex::new(HashMap::new()));
static PLUGIN_QUEUES: LazyLock<RwLock<HashMap<String, Vec<Message>>>> = LazyLock::new(|| RwLock::new(HashMap::new()));
static PROPERTY_INSPECTOR_QUEUES: LazyLock<RwLock<HashMap<String, Vec<Message>>>> = LazyLock::new(|| RwLock::new(HashMap::new()));

pub async fn registered_plugins() -> Vec<String> {
	PLUGIN_SOCKETS.lock().await.keys().map(|x| x.to_owned()).collect()
}

/// Forget a plugin's WebSocket once its process has been stopped, so that events sent before its replacement
/// registers are queued for the new process instead of being written to the closed connection.
pub async fn forget_plugin_socket(uuid: &str) {
	if let Some(mut socket) = PLUGIN_SOCKETS.lock().await.remove(uuid) {
		let _ = socket.close().await;
	}
}

/// Register a plugin or property inspector to send and receive events with its WebSocket.
pub async fn register_plugin(event: RegisterEvent, stream: WebSocketStream<TcpStream>) {
	let (mut read, write) = stream.split();
	match event {
		RegisterEvent::RegisterPlugin { uuid } => {
			// Holding the lock until the socket is stored means nothing sent meanwhile can be queued and then missed.
			let mut sockets = PLUGIN_SOCKETS.lock().await;
			if sockets.contains_key(&uuid) {
				log::error!("Plugin {} is already registered; ignoring duplicate registration", uuid);
				return;
			}
			log::debug!("Registered plugin {}", uuid);
			// Deliver what was sent before the plugin connected, once: a later process must not receive it again.
			if let Some(queue) = PLUGIN_QUEUES.write().await.remove(&uuid) {
				for message in queue {
					let _ = read.feed(message).await;
				}
				let _ = read.flush().await;
			}
			sockets.insert(uuid.clone(), read);
			drop(sockets);
			tokio::spawn(async move {
				let uuid = uuid;
				let mut write = write;
				(&mut write).for_each(|event| inbound::process_incoming_message(event, &uuid, false)).await;
				// Only forget this connection's own socket: a restarted plugin may have registered a new one already.
				let mut sockets = PLUGIN_SOCKETS.lock().await;
				if sockets.get(&uuid).is_some_and(|socket| write.is_pair_of(socket)) {
					sockets.remove(&uuid);
				}
			});
		}
		RegisterEvent::RegisterPropertyInspector { uuid } => {
			if PROPERTY_INSPECTOR_SOCKETS.lock().await.contains_key(&uuid) {
				return;
			}
			if let Some(queue) = PROPERTY_INSPECTOR_QUEUES.read().await.get(&uuid) {
				for message in queue {
					let _ = read.feed(message.clone()).await;
				}
				let _ = read.flush().await;
			}
			PROPERTY_INSPECTOR_SOCKETS.lock().await.insert(uuid.clone(), read);
			tokio::spawn(async move {
				let uuid = uuid;
				write.for_each(|event| inbound::process_incoming_message_pi(event, &uuid)).await;
				PROPERTY_INSPECTOR_SOCKETS.lock().await.remove(&uuid);
			});
		}
	};
}
