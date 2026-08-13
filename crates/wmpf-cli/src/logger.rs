/// create_logger() -> Logger { info, error }

#[derive(Clone)]
pub struct Logger;

impl Logger {
    pub fn new() -> Self {
        Self
    }

    pub fn info(&self, msg: &str) {
        println!("{}", msg);
    }

    pub fn error(&self, msg: &str) {
        eprintln!("{}", msg);
    }
}
