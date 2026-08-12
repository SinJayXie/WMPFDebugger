/// create_logger(options) -> Logger { info, error, main_debug, hook_debug }

use crate::cli::CliOptions;

#[derive(Clone)]
#[allow(dead_code)]
pub struct Logger {
    pub debug_main: bool,
    pub debug_hook: bool,
}

#[allow(dead_code)]
impl Logger {
    pub fn new(options: &CliOptions) -> Self {
        Self {
            debug_main: options.debug_main,
            debug_hook: options.debug_hook,
        }
    }

    pub fn info(&self, msg: &str) {
        println!("{}", msg);
    }

    pub fn error(&self, msg: &str) {
        eprintln!("{}", msg);
    }

    pub fn main_debug(&self, msg: &str) {
        if self.debug_main {
            println!("{}", msg);
        }
    }

    pub fn hook_debug(&self, msg: &str) {
        if self.debug_hook {
            println!("{}", msg);
        }
    }
}
