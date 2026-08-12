// 100% replication of src/index.ts proxy_server function (lines 104-137)
// Receives text CDP from Chrome DevTools → emit proxymessage
// Listens to cdpmessage → send text to connected devtools

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::router::Router;

pub struct CdpServer {
    port: u16,
    router: Arc<Mutex<Router>>,
}

impl CdpServer {
    pub fn new(port: u16, router: Arc<Mutex<Router>>) -> Self {
        Self { port, router }
    }

    pub async fn run(&self) -> Result<()> {
        let addr = format!("127.0.0.1:{}", self.port);
        let listener = TcpListener::bind(&addr).await?;
        println!("[server] proxy server running on ws://{}", addr);
        println!(
            "[server] link: devtools://devtools/bundled/inspector.html?ws=127.0.0.1:{}",
            self.port
        );

        while let Ok((stream, peer)) = listener.accept().await {
            println!("[cdp] CDP client connected: {}", peer);

            let ws_stream = match accept_async(stream).await {
                Ok(ws) => ws,
                Err(e) => {
                    eprintln!("[cdp] websocket accept error: {}", e);
                    continue;
                }
            };

            let (mut ws_sender, mut ws_receiver) = ws_stream.split();

            // DevTools → proxy: read text → emit proxymessage
            let router_send = self.router.clone();

            let send_handle = tokio::spawn(async move {
                while let Some(msg) = ws_receiver.next().await {
                    match msg {
                        Ok(WsMessage::Text(text)) => {
                            let r = router_send.lock().await;
                            r.emit_proxymessage(text);
                        }
                        Ok(WsMessage::Close(_)) => {
                            println!("[cdp] CDP client disconnected: {}", peer);
                            break;
                        }
                        Err(e) => {
                            eprintln!("[cdp] ws error: {}", e);
                            break;
                        }
                        _ => {}
                    }
                }
            });

            // cdpmessage → DevTools: read broadcast → send text to devtools
            let mut cdp_rx = {
                let r = self.router.lock().await;
                r.subscribe_cdp()
            };

            let recv_handle = tokio::spawn(async move {
                loop {
                    match cdp_rx.recv().await {
                        Ok(payload) => {
                            if ws_sender.send(WsMessage::Text(payload)).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            eprintln!("[cdp] broadcast lagged by {} messages", n);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            tokio::select! {
                _ = send_handle => {},
                _ = recv_handle => {},
            }
        }

        Ok(())
    }
}
