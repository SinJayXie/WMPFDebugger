// 100% replication of src/third-party/RemoteDebugConstants.js
// All numeric values must match the JS source exactly.

/// ResponseType: numeric command codes for server→client responses
pub mod response_type {
    pub const MESSAGE_NOTIFY: u32 = 1000;
    pub const SEND_DEBUG_MESSAGE: u32 = 2000;
    pub const HEARTBEAT: u32 = 2001;
    pub const LOGIN: u32 = 2002;
    pub const JOIN_ROOM: u32 = 2003;
    pub const QUIT_ROOM: u32 = 2004;
    pub const SYNC_MESSAGE: u32 = 2005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 1006;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const UNKNOWN: i32 = -1;

    /// Reverse lookup: code → label (for _comment logging, codex function `r` L13-L15)
    pub fn to_label(code: u32) -> &'static str {
        match code {
            MESSAGE_NOTIFY => "MessageNotify",
            MESSAGE_NOTIFY_PARALLELLY => "MessageNotifyParallelly",
            SEND_DEBUG_MESSAGE => "SendDebugMessage",
            HEARTBEAT => "Heartbeat",
            LOGIN => "Login",
            JOIN_ROOM => "JoinRoom",
            QUIT_ROOM => "QuitRoom",
            SYNC_MESSAGE => "SyncMessage",
            SEND_DEBUG_MESSAGE_PARALLELLY => "SendDebugMessageParallelly",
            EVENT_NOTIFY_BEGIN => "EventNotifyBegin",
            EVENT_NOTIFY_END => "EventNotifyEnd",
            EVENT_NOTIFY_BLOCK => "EventNotifyBlock",
            _ => "<unknown>",
        }
    }
}

/// CompressAlgo bitmask
pub mod compress_algo {
    pub const NONE: u32 = 0;
    pub const ZLIB: u32 = 1;
}

/// RequestType: same numeric values as ResponseType (different name, same codes)
pub mod request_type {
    pub const MESSAGE_NOTIFY: u32 = 1000;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 1006;
    pub const SEND_DEBUG_MESSAGE: u32 = 2000;
    pub const HEARTBEAT: u32 = 2001;
    pub const LOGIN: u32 = 2002;
    pub const JOIN_ROOM: u32 = 2003;
    pub const QUIT_ROOM: u32 = 2004;
    pub const SYNC_MESSAGE: u32 = 2005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const UNKNOWN: i32 = -1;
}

/// ClientRequestType: client-side request codes (mirrored values)
pub mod client_request_type {
    pub const SEND_DEBUG_MESSAGE: u32 = 1000;
    pub const HEARTBEAT: u32 = 1001;
    pub const LOGIN: u32 = 1002;
    pub const JOIN_ROOM: u32 = 1003;
    pub const QUIT_ROOM: u32 = 1004;
    pub const SYNC_MESSAGE: u32 = 1005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 1006;
    pub const MESSAGE_NOTIFY: u32 = 2000;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const UNKNOWN: i32 = -1;
}

/// ClientResponseType: same values as ClientRequestType
pub mod client_response_type {
    pub const SEND_DEBUG_MESSAGE: u32 = 1000;
    pub const HEARTBEAT: u32 = 1001;
    pub const LOGIN: u32 = 1002;
    pub const JOIN_ROOM: u32 = 1003;
    pub const QUIT_ROOM: u32 = 1004;
    pub const SYNC_MESSAGE: u32 = 1005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 1006;
    pub const MESSAGE_NOTIFY: u32 = 2000;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const UNKNOWN: i32 = -1;
}

/// RequestCmd: maps RequestType to corresponding command (same numeric space)
pub mod request_cmd {
    pub const MESSAGE_NOTIFY: u32 = 1000;
    pub const SEND_DEBUG_MESSAGE: u32 = 2000;
    pub const HEARTBEAT: u32 = 2001;
    pub const LOGIN: u32 = 2002;
    pub const JOIN_ROOM: u32 = 2003;
    pub const QUIT_ROOM: u32 = 2004;
    pub const SYNC_MESSAGE: u32 = 2005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 1006;
    pub const UNKNOWN: i32 = -1;
}

/// ClientRequestCmd
pub mod client_request_cmd {
    pub const SEND_DEBUG_MESSAGE: u32 = 1000;
    pub const HEARTBEAT: u32 = 1001;
    pub const LOGIN: u32 = 1002;
    pub const JOIN_ROOM: u32 = 1003;
    pub const QUIT_ROOM: u32 = 1004;
    pub const SYNC_MESSAGE: u32 = 1005;
    pub const SEND_DEBUG_MESSAGE_PARALLELLY: u32 = 1006;
    pub const MESSAGE_NOTIFY: u32 = 2000;
    pub const MESSAGE_NOTIFY_PARALLELLY: u32 = 2006;
    pub const EVENT_NOTIFY_BEGIN: u32 = 3001;
    pub const EVENT_NOTIFY_END: u32 = 3002;
    pub const EVENT_NOTIFY_BLOCK: u32 = 3003;
    pub const UNKNOWN: i32 = -1;
}

/// DebugMessageCategory — these are string values used for the `category` field
/// in WARemoteDebug_DebugMessage (used in codex.js for switch comparisons)
pub mod debug_message_category {
    pub const SETUP_CONTEXT: &str = "setupContext";
    pub const CALL_INTERFACE: &str = "callInterface";
    pub const EVALUATE_JAVASCRIPT: &str = "evaluateJavascript";
    pub const CALL_INTERFACE_RESULT: &str = "callInterfaceResult";
    pub const EVALUATE_JAVASCRIPT_RESULT: &str = "evaluateJavascriptResult";
    pub const BREAKPOINT: &str = "breakpoint";
    pub const PING: &str = "ping";
    pub const PONG: &str = "pong";
    pub const DOM_OP: &str = "domOp";
    pub const DOM_EVENT: &str = "domEvent";
    pub const NETWORK_DEBUG_API: &str = "networkDebugAPI";
    pub const CHROME_DEVTOOLS: &str = "chromeDevtools";
    pub const CHROME_DEVTOOLS_RESULT: &str = "chromeDevtoolsResult";
    pub const ADD_JS_CONTEXT: &str = "addJsContext";
    pub const REMOVE_JS_CONTEXT: &str = "removeJsContext";
    pub const CONNECT_JS_CONTEXT: &str = "connectJsContext";
    pub const ENGINE_EVENT: &str = "engineEvent";
    pub const ENGINE_OP: &str = "engineOp";
    pub const CUSTOM_MESSAGE: &str = "customMessage";
}

/// OnLoadStart scene override whitelist — values that get rewritten to 1101
pub const SCENE_WHITELIST: &[u32] = &[
    1005, 1007, 1008, 1027, 1035, 1053, 1074,
    1145, 1178, 1256, 1260, 1302, 1308,
];

/// requestCmdForType: maps RequestType → RequestCmd (codex function `i`, L17-L48)
pub fn request_cmd_for_type(t: u32) -> i32 {
    if t == request_type::LOGIN {
        request_cmd::LOGIN as i32
    } else if t == request_type::EVENT_NOTIFY_BEGIN {
        request_cmd::EVENT_NOTIFY_BEGIN as i32
    } else if t == request_type::EVENT_NOTIFY_BLOCK {
        request_cmd::EVENT_NOTIFY_BLOCK as i32
    } else if t == request_type::EVENT_NOTIFY_END {
        request_cmd::EVENT_NOTIFY_END as i32
    } else if t == request_type::HEARTBEAT {
        request_cmd::HEARTBEAT as i32
    } else if t == request_type::JOIN_ROOM {
        request_cmd::JOIN_ROOM as i32
    } else if t == request_type::MESSAGE_NOTIFY_PARALLELLY {
        request_cmd::MESSAGE_NOTIFY_PARALLELLY as i32
    } else if t == request_type::MESSAGE_NOTIFY {
        request_cmd::MESSAGE_NOTIFY as i32
    } else if t == request_type::QUIT_ROOM {
        request_cmd::QUIT_ROOM as i32
    } else if t == request_type::SEND_DEBUG_MESSAGE {
        request_cmd::SEND_DEBUG_MESSAGE as i32
    } else if t == request_type::SYNC_MESSAGE {
        request_cmd::SYNC_MESSAGE as i32
    } else if t == request_type::SEND_DEBUG_MESSAGE_PARALLELLY {
        request_cmd::SEND_DEBUG_MESSAGE_PARALLELLY as i32
    } else if t == response_type::MESSAGE_NOTIFY_PARALLELLY {
        request_cmd::MESSAGE_NOTIFY_PARALLELLY as i32
    } else {
        request_cmd::UNKNOWN
    }
}

/// clientRequestCmdForType: maps ClientResponseType → ClientRequestCmd (codex function `m`, L50-L79)
pub fn client_request_cmd_for_type(t: u32) -> i32 {
    if t == client_response_type::LOGIN {
        client_request_cmd::LOGIN as i32
    } else if t == client_response_type::EVENT_NOTIFY_BEGIN {
        client_request_cmd::EVENT_NOTIFY_BEGIN as i32
    } else if t == client_response_type::EVENT_NOTIFY_BLOCK {
        client_request_cmd::EVENT_NOTIFY_BLOCK as i32
    } else if t == client_response_type::EVENT_NOTIFY_END {
        client_request_cmd::EVENT_NOTIFY_END as i32
    } else if t == client_response_type::HEARTBEAT {
        client_request_cmd::HEARTBEAT as i32
    } else if t == client_response_type::JOIN_ROOM {
        client_request_cmd::JOIN_ROOM as i32
    } else if t == client_response_type::MESSAGE_NOTIFY_PARALLELLY {
        client_request_cmd::MESSAGE_NOTIFY_PARALLELLY as i32
    } else if t == client_response_type::MESSAGE_NOTIFY {
        client_request_cmd::MESSAGE_NOTIFY as i32
    } else if t == client_response_type::QUIT_ROOM {
        client_request_cmd::QUIT_ROOM as i32
    } else if t == client_response_type::SEND_DEBUG_MESSAGE {
        client_request_cmd::SEND_DEBUG_MESSAGE as i32
    } else if t == client_response_type::SYNC_MESSAGE {
        client_request_cmd::SYNC_MESSAGE as i32
    } else if t == client_response_type::SEND_DEBUG_MESSAGE_PARALLELLY {
        client_request_cmd::SEND_DEBUG_MESSAGE_PARALLELLY as i32
    } else {
        client_request_cmd::UNKNOWN
    }
}
