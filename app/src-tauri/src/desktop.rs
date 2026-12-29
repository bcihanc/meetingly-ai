//! What the app does outside of its own windows with a report: it hands a link to the program of the user, fills the
//! clipboard, and asks where a file goes. Each of these follows a press of the user. The tests and a smoke run have a
//! made-up desktop, on which nothing opens.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub mod mac;

use std::path::PathBuf;

#[async_trait::async_trait]
pub trait Desktop: Send + Sync {
    /// False when no program has taken the link. It is never logged: it can hold a whole mail.
    async fn open(&self, link: &str) -> bool;
    /// False when the clipboard did not take the text.
    fn copy(&self, text: &str) -> bool;
    /// Where the user wants a new PDF, which would be called `name`. `Some(None)` when they have changed their mind, and None
    /// when they could not be asked.
    async fn place_for_pdf(&self, name: &str) -> Option<Option<PathBuf>>;
    /// Stealth mode was switched on or off, also for a dialog that is open.
    fn set_stealth(&self, is_on: bool);
}

/// The desktop of a smoke run: links and texts go nowhere, and files into a folder.
pub struct Folder(pub PathBuf);

#[async_trait::async_trait]
impl Desktop for Folder {
    async fn open(&self, _link: &str) -> bool {
        true
    }

    fn copy(&self, _text: &str) -> bool {
        true
    }

    async fn place_for_pdf(&self, name: &str) -> Option<Option<PathBuf>> {
        std::fs::create_dir_all(&self.0).ok()?;
        Some(Some(self.0.join(name)))
    }

    fn set_stealth(&self, _is_on: bool) {}
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// It writes down what was done, in this order.
    #[derive(Default)]
    pub struct MadeUp {
        pub done: Mutex<Vec<String>>,
        /// Where the user wants the file. None: they press Cancel.
        pub place: Option<PathBuf>,
        pub is_broken: bool,
        pub has_no_clipboard: bool,
    }

    impl MadeUp {
        pub fn done(&self) -> Vec<String> {
            std::mem::take(&mut self.done.lock().unwrap())
        }
    }

    #[async_trait::async_trait]
    impl Desktop for MadeUp {
        async fn open(&self, link: &str) -> bool {
            self.done.lock().unwrap().push(format!("open {link}"));
            !self.is_broken
        }

        fn copy(&self, text: &str) -> bool {
            self.done.lock().unwrap().push(format!("copy {text}"));
            !self.is_broken && !self.has_no_clipboard
        }

        async fn place_for_pdf(&self, name: &str) -> Option<Option<PathBuf>> {
            self.done.lock().unwrap().push(format!("ask {name}"));
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            (!self.is_broken).then(|| self.place.clone())
        }

        fn set_stealth(&self, is_on: bool) {
            self.done.lock().unwrap().push(format!("stealth {is_on}"));
        }
    }
}
