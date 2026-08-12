pub mod constants;
pub mod codex;

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/wa_remote_debug.rs"));
}
