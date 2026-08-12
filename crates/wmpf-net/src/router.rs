// Message router — 100% replication of Node's debugMessageEmitter
// Two event channels:
//   cdpmessage:  debug_server → CDP clients (chromeDevtoolsResult payload text)
//   proxymessage: CDP clients → debug_server (devtools command → WMPF runtime)

use tokio::sync::broadcast;

pub struct Router {
    /// CDP result messages to be sent to connected devtools
    cdp_tx: broadcast::Sender<String>,
    /// DevTools commands (raw text) to be proxied to WMPF runtime via debug server WS
    proxy_tx: broadcast::Sender<String>,
}

impl Router {
    pub fn new() -> Self {
        let (cdp_tx, _) = broadcast::channel::<String>(256);
        let (proxy_tx, _) = broadcast::channel::<String>(256);
        Self {
            cdp_tx,
            proxy_tx,
        }
    }

    pub fn subscribe_cdp(&self) -> broadcast::Receiver<String> {
        self.cdp_tx.subscribe()
    }

    /// Subscribe to proxy messages (one per mini-app connection)
    pub fn subscribe_proxy(&self) -> broadcast::Receiver<String> {
        self.proxy_tx.subscribe()
    }

    /// CDP result → devtools
    pub fn emit_cdpmessage(&self, payload: String) {
        let _ = self.cdp_tx.send(payload);
    }

    /// DevTools command → WMPF (raw text, debug_server will encode)
    pub fn emit_proxymessage(&self, text: String) {
        let _ = self.proxy_tx.send(text);
    }
}
