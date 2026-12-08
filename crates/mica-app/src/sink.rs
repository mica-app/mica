//! String-keyed settings access for the launch animation and the intro. The app implements it
//! over the real settings (`startup.rs`); demos and tests use [`MemorySettings`].
use std::cell::RefCell;
use std::collections::HashMap;

pub trait SettingsSink {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str);
}

/// In-memory stand-in used by the demos and tests.
#[derive(Default)]
pub struct MemorySettings(RefCell<HashMap<String, String>>);

impl SettingsSink for MemorySettings {
    fn get(&self, key: &str) -> Option<String> {
        self.0.borrow().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) {
        self.0.borrow_mut().insert(key.to_owned(), value.to_owned());
    }
}
