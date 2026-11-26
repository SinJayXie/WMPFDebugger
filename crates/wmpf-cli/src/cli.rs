// 100% replication of src/cli.ts
// parse_cli_options() -> CliOptions

/// Default remote debug server port (do not change)
pub const DEBUG_PORT: u16 = 9421;
/// Default CDP proxy server port
pub const CDP_PORT: u16 = 62000;

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub debug_port: u16,
    pub cdp_port: u16,
    pub debug_hook: bool,
    pub auto_detect: bool,
    /// Path to wmpf_agent.dll (default: next to exe)
    pub dll_path: String,
}

fn print_help() {
    eprintln!(
        "Usage: wmpf-debugger-rust [options]\n\n\
Options:\n  \
  --debug-port <port>  Remote debug server port (default: {})\n  \
  --cdp-port <port>    CDP proxy server port (default: {})\n  \
  --debug-hook         Output hook client messages\n  \
  --auto-detect        Force hook-offset detection even if a config exists\n  \
  --dll-path <path>    Path to wmpf_agent.dll (default: wmpf_agent.dll next to exe)\n  \
  -h, --help           Show this help message",
        DEBUG_PORT, CDP_PORT
    );
}

fn parse_port(name: &str, value: Option<&str>, default: u16) -> Result<u16, String> {
    match value {
        None => Ok(default),
        Some(v) => {
            let port: u16 = v
                .parse()
                .map_err(|_| format!("[main] invalid {}: {}", name, v))?;
            if port == 0 {
                Err(format!("[main] invalid {}: {}", name, v))
            } else {
                Ok(port)
            }
        }
    }
}

pub fn parse_cli_options() -> Result<CliOptions, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    let mut debug_port: Option<&str> = None;
    let mut cdp_port: Option<&str> = None;
    let mut debug_hook = false;
    let mut auto_detect = false;
    let mut dll_path: Option<String> = None;

    while i < args.len() {
        match args[i].as_str() {
            "--debug-port" => {
                i += 1;
                if i < args.len() {
                    debug_port = Some(&args[i]);
                } else {
                    return Err("[main] --debug-port requires a value".to_string());
                }
            }
            "--cdp-port" => {
                i += 1;
                if i < args.len() {
                    cdp_port = Some(&args[i]);
                } else {
                    return Err("[main] --cdp-port requires a value".to_string());
                }
            }
            "--dll-path" => {
                i += 1;
                if i < args.len() {
                    dll_path = Some(args[i].clone());
                } else {
                    return Err("[main] --dll-path requires a value".to_string());
                }
            }
            "--debug-hook" => debug_hook = true,
            "--auto-detect" => auto_detect = true,
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                eprintln!("[main] unknown option: {}", other);
                print_help();
                std::process::exit(1);
            }
        }
        i += 1;
    }

    // Default DLL path: next to the exe
    let dll_path = dll_path.unwrap_or_else(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_default();
        exe_dir
            .join("wmpf_agent.dll")
            .to_string_lossy()
            .to_string()
    });

    Ok(CliOptions {
        debug_port: parse_port("--debug-port", debug_port, DEBUG_PORT)?,
        cdp_port: parse_port("--cdp-port", cdp_port, CDP_PORT)?,
        debug_hook,
        auto_detect,
        dll_path,
    })
}
