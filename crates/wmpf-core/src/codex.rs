// 100% replication of src/third-party/RemoteDebugCodex.js
// Functions: wrapDebugMessageData (b), unwrapDebugMessageData (c)

use anyhow::{Context, Result};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use prost::Message;
use std::io::{Read, Write};
use uuid::Uuid;

use crate::constants::{self, compress_algo, debug_message_category, response_type};
use crate::proto::*;

fn uuidv4() -> String {
    Uuid::new_v4().to_string()
}

#[allow(dead_code)]
fn response_label(code: u32) -> &'static str {
    response_type::to_label(code)
}

pub fn parse_hex_offset(s: &str) -> Result<u64> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(s, 16).context("invalid hex offset")
}

pub fn wrap_debug_message_data(
    seq: u32,
    category: &str,
    inner_data: &[u8],
    compress_algo_val: u32,
    original_size: u32,
) -> Result<(Vec<u8>, u32)> {
    let (data, original_sz) = if compress_algo_val & compress_algo::ZLIB != 0 {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(inner_data)?;
        let compressed = encoder.finish()?;
        (compressed, inner_data.len() as u32)
    } else {
        (inner_data.to_vec(), original_size)
    };

    let debug_message = WaRemoteDebugDebugMessage {
        seq,
        after: 0,
        category: category.to_string(),
        data,
        compress_algo: compress_algo_val,
        original_size: original_sz,
    };

    let debug_msg_bytes = debug_message.encode_to_vec();

    let cmd = constants::request_cmd_for_type(response_type::SEND_DEBUG_MESSAGE);
    let data_format = WaRemoteDebugDataFormat {
        cmd: cmd as u32,
        uuid: uuidv4(),
        data: debug_msg_bytes,
    };

    let buffer = data_format.encode_to_vec();
    Ok((buffer, original_sz))
}

pub fn unwrap_debug_message_data(
    source_message: &WaRemoteDebugDebugMessage,
) -> Result<(String, Vec<u8>)> {
    let category = source_message.category.clone();
    let raw_data = &source_message.data;
    let compress = source_message.compress_algo;

    let data = if compress & compress_algo::ZLIB != 0 {
        let mut decoder = ZlibDecoder::new(raw_data.as_slice());
        let mut decompressed = Vec::new();
        decoder.read_to_end(&mut decompressed)?;
        decompressed
    } else {
        raw_data.clone()
    };

    Ok((category, data))
}

#[allow(dead_code)]
pub fn encode_inner_message(_category: &str, buf: &[u8]) -> Vec<u8> {
    buf.to_vec()
}

pub fn decode_inner_by_category(
    category: &str,
    data: &[u8],
) -> Result<DecodedMessage> {
    use debug_message_category::*;

    match category {
        SETUP_CONTEXT => {
            let msg = WaRemoteDebugSetupContext::decode(data)?;
            Ok(DecodedMessage::SetupContext(msg))
        }
        CALL_INTERFACE => {
            let msg = WaRemoteDebugCallInterface::decode(data)?;
            Ok(DecodedMessage::CallInterface(msg))
        }
        CALL_INTERFACE_RESULT => {
            let msg = WaRemoteDebugCallInterfaceResult::decode(data)?;
            Ok(DecodedMessage::CallInterfaceResult(msg))
        }
        EVALUATE_JAVASCRIPT => {
            let msg = WaRemoteDebugEvaluateJavascript::decode(data)?;
            Ok(DecodedMessage::EvaluateJavascript(msg))
        }
        EVALUATE_JAVASCRIPT_RESULT => {
            let msg = WaRemoteDebugEvaluateJavascriptResult::decode(data)?;
            Ok(DecodedMessage::EvaluateJavascriptResult(msg))
        }
        BREAKPOINT => {
            let msg = WaRemoteDebugBreakpoint::decode(data)?;
            Ok(DecodedMessage::Breakpoint(msg))
        }
        PING => {
            let msg = WaRemoteDebugPing::decode(data)?;
            Ok(DecodedMessage::Ping(msg))
        }
        PONG => {
            let msg = WaRemoteDebugPong::decode(data)?;
            Ok(DecodedMessage::Pong(msg))
        }
        DOM_OP => {
            let msg = WaRemoteDebugDomOp::decode(data)?;
            Ok(DecodedMessage::DomOp(msg))
        }
        DOM_EVENT => {
            let msg = WaRemoteDebugDomEvent::decode(data)?;
            Ok(DecodedMessage::DomEvent(msg))
        }
        NETWORK_DEBUG_API => {
            let msg = WaRemoteDebugNetworkDebugApi::decode(data)?;
            Ok(DecodedMessage::NetworkDebugApi(msg))
        }
        CHROME_DEVTOOLS => {
            let msg = WaRemoteDebugChromeDevtools::decode(data)?;
            Ok(DecodedMessage::ChromeDevtools(msg))
        }
        CHROME_DEVTOOLS_RESULT => {
            let msg = WaRemoteDebugChromeDevtoolsResult::decode(data)?;
            Ok(DecodedMessage::ChromeDevtoolsResult(msg))
        }
        ADD_JS_CONTEXT => {
            let msg = WaRemoteDebugAddJsContext::decode(data)?;
            Ok(DecodedMessage::AddJsContext(msg))
        }
        REMOVE_JS_CONTEXT => {
            let msg = WaRemoteDebugRemoveJsContext::decode(data)?;
            Ok(DecodedMessage::RemoveJsContext(msg))
        }
        CONNECT_JS_CONTEXT => {
            let msg = WaRemoteDebugConnectJsContext::decode(data)?;
            Ok(DecodedMessage::ConnectJsContext(msg))
        }
        CUSTOM_MESSAGE => {
            let msg = WaRemoteDebugCustomMessage::decode(data)?;
            Ok(DecodedMessage::CustomMessage(msg))
        }
        _ => Ok(DecodedMessage::Raw(data.to_vec())),
    }
}

#[derive(Debug)]
pub enum DecodedMessage {
    SetupContext(WaRemoteDebugSetupContext),
    CallInterface(WaRemoteDebugCallInterface),
    CallInterfaceResult(WaRemoteDebugCallInterfaceResult),
    EvaluateJavascript(WaRemoteDebugEvaluateJavascript),
    EvaluateJavascriptResult(WaRemoteDebugEvaluateJavascriptResult),
    Breakpoint(WaRemoteDebugBreakpoint),
    Ping(WaRemoteDebugPing),
    Pong(WaRemoteDebugPong),
    DomOp(WaRemoteDebugDomOp),
    DomEvent(WaRemoteDebugDomEvent),
    NetworkDebugApi(WaRemoteDebugNetworkDebugApi),
    ChromeDevtools(WaRemoteDebugChromeDevtools),
    ChromeDevtoolsResult(WaRemoteDebugChromeDevtoolsResult),
    AddJsContext(WaRemoteDebugAddJsContext),
    RemoveJsContext(WaRemoteDebugRemoveJsContext),
    ConnectJsContext(WaRemoteDebugConnectJsContext),
    CustomMessage(WaRemoteDebugCustomMessage),
    Raw(Vec<u8>),
}

impl DecodedMessage {
    pub fn encode_to_vec(&self) -> Vec<u8> {
        match self {
            DecodedMessage::SetupContext(m) => m.encode_to_vec(),
            DecodedMessage::CallInterface(m) => m.encode_to_vec(),
            DecodedMessage::CallInterfaceResult(m) => m.encode_to_vec(),
            DecodedMessage::EvaluateJavascript(m) => m.encode_to_vec(),
            DecodedMessage::EvaluateJavascriptResult(m) => m.encode_to_vec(),
            DecodedMessage::Breakpoint(m) => m.encode_to_vec(),
            DecodedMessage::Ping(m) => m.encode_to_vec(),
            DecodedMessage::Pong(m) => m.encode_to_vec(),
            DecodedMessage::DomOp(m) => m.encode_to_vec(),
            DecodedMessage::DomEvent(m) => m.encode_to_vec(),
            DecodedMessage::NetworkDebugApi(m) => m.encode_to_vec(),
            DecodedMessage::ChromeDevtools(m) => m.encode_to_vec(),
            DecodedMessage::ChromeDevtoolsResult(m) => m.encode_to_vec(),
            DecodedMessage::AddJsContext(m) => m.encode_to_vec(),
            DecodedMessage::RemoveJsContext(m) => m.encode_to_vec(),
            DecodedMessage::ConnectJsContext(m) => m.encode_to_vec(),
            DecodedMessage::CustomMessage(m) => m.encode_to_vec(),
            DecodedMessage::Raw(b) => b.clone(),
        }
    }
}
