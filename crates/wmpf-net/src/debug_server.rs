// 100% replication of src/index.ts debug_server function (lines 23-101)
// Receives binary protobuf from WMPF runtime → decode → unwrap
// chromeDevtoolsResult → emit cdpmessage to router
// proxymessage event → wrap & encode → send binary to WMPF

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use wmpf_core::codex::{unwrap_debug_message_data, decode_inner_by_category};
use wmpf_core::constants::debug_message_category;
use wmpf_core::proto::{WaRemoteDebugDebugMessage, WaRemoteDebugChromeDevtools};

use crate::router::Router;

pub struct DebugServer {
    port: u16,
    router: Arc<Mutex<Router>>,
}

impl DebugServer {
    pub fn new(port: u16, router: Arc<Mutex<Router>>) -> Self {
        Self { port, router }
    }

    pub async fn run(&mut self) -> Result<()> {
        let addr = format!("127.0.0.1:{}", self.port);
        let listener = TcpListener::bind(&addr).await?;
        println!("[server] debug server running on ws://{}", addr);
        println!("[server] debug server waiting for miniapp to connect...");

        let router = self.router.clone();

        while let Ok((stream, peer)) = listener.accept().await {
            println!("[miniapp] miniapp client connected: {}", peer);

            let ws_stream = match accept_async(stream).await {
                Ok(ws) => ws,
                Err(e) => {
                    eprintln!("[miniapp] websocket accept error: {}", e);
                    continue;
                }
            };

            let (mut ws_sender, mut ws_receiver) = ws_stream.split();
            let router_clone = router.clone();

            // WMPF → debug server: receive binary, decode, emit cdpmessage
            let recv_handle = tokio::spawn(async move {
                while let Some(msg) = ws_receiver.next().await {
                    match msg {
                        Ok(WsMessage::Binary(data)) => {
                            let debug_msg = match WaRemoteDebugDebugMessage::decode(data.as_slice()) {
                                Ok(m) => m,
                                Err(e) => {
                                    eprintln!("[miniapp] decode error: {}", e);
                                    continue;
                                }
                            };

                            let (category, inner_bytes) = match unwrap_debug_message_data(&debug_msg) {
                                Ok(r) => r,
                                Err(e) => {
                                    eprintln!("[miniapp] unwrap error: {}", e);
                                    continue;
                                }
                            };

                            if category == debug_message_category::CHROME_DEVTOOLS_RESULT {
                                if let Ok(decoded) = decode_inner_by_category(&category, &inner_bytes) {
                                    if let wmpf_core::codex::DecodedMessage::ChromeDevtoolsResult(ref m) = decoded {
                                        let router = router_clone.lock().await;
                                        router.emit_cdpmessage(m.payload.clone());
                                    }
                                }
                            }
                        }
                        Ok(WsMessage::Close(_)) => {
                            println!("[miniapp] miniapp client disconnected: {}", peer);
                            break;
                        }
                        Err(e) => {
                            eprintln!("[miniapp] ws error: {}", e);
                            break;
                        }
                        _ => {}
                    }
                }
            });

            // proxy → WMPF: subscribe to proxy broadcast, read text, wrap as ChromeDevtools → send binary
            let router_for_proxy = router.clone();
            let proxy_handle = tokio::spawn(async move {
                let mut rx = router_for_proxy.lock().await.subscribe_proxy();

                let mut message_counter: u32 = 0;
                while let Ok(text) = rx.recv().await {
                    message_counter += 1;

                    let cdt = WaRemoteDebugChromeDevtools {
                        op_id: (rand::random::<f64>() * 100.0).round() as u64,
                        payload: text,
                        jscontext_id: String::new(),
                    };
                    let cdt_bytes = cdt.encode_to_vec();

                    let out = WaRemoteDebugDebugMessage {
                        seq: message_counter,
                        after: 0,
                        category: debug_message_category::CHROME_DEVTOOLS.to_string(),
                        data: cdt_bytes,
                        compress_algo: 0,
                        original_size: 0,
                    };
                    let encoded = out.encode_to_vec();

                    if ws_sender.send(WsMessage::Binary(encoded)).await.is_err() {
                        break;
                    }
                }
            });

            // Wait for either task to finish (WMPF disconnects)
            tokio::select! {
                _ = recv_handle => {},
                _ = proxy_handle => {},
            }
        }

        Ok(())
    }
}
