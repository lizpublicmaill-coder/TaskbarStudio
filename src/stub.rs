//! Non-Windows stand-in so the UI and data logic can be developed and tested elsewhere.

use crate::settings::{Effects, Native};

#[derive(Default)]
pub struct Report(pub Vec<String>);

impl Report {
    pub fn message(&self, ok: &str) -> String {
        if self.0.is_empty() { ok.into() } else { self.0.join("\n") }
    }
}

fn unsupported() -> Report {
    Report(vec!["Preview build: the taskbar can only be changed on Windows 11.".into()])
}

pub fn build_number() -> u32 {
    0
}
pub fn read_native() -> Native {
    Native::default()
}
pub fn apply(_: &Native, _: &Effects, _: bool, _: bool, _: bool) -> Report {
    unsupported()
}
pub fn restore() -> Report {
    unsupported()
}
pub fn set_autostart(_: bool) -> Result<(), String> {
    Ok(())
}
pub fn run_agent() {}
pub fn notify(text: &str) {
    println!("{text}");
}
pub fn open(_: &str) {}
