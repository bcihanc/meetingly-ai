//! The desktop of a Mac.

use super::Desktop;
use crate::objc::careful;
use crate::settings::SettingsStore;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSModalPanelWindowLevel, NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString, NSSavePanel, NSWindowSharingType,
    NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTTypePDF;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::AppHandle;
use tokio::sync::oneshot;

pub struct MacDesktop {
    app: AppHandle,
    settings: Arc<SettingsStore>,
}

thread_local! {
    /// On the main thread: the dialog that is open.
    static OPEN: RefCell<Option<Retained<NSSavePanel>>> = RefCell::default();
}

impl MacDesktop {
    pub fn new(app: AppHandle, settings: Arc<SettingsStore>) -> MacDesktop {
        MacDesktop { app, settings }
    }
}

/// As the app's own windows in stealth mode, and no surer than there (`set_stealth` in windows.rs): the name of the file has
/// the title of the meeting.
fn protect(dialog: &NSSavePanel, is_hidden: bool) {
    dialog.setSharingType(if is_hidden { NSWindowSharingType::None } else { NSWindowSharingType::ReadOnly });
}

#[async_trait::async_trait]
impl Desktop for MacDesktop {
    async fn open(&self, link: &str) -> bool {
        let (opened, answer) = oneshot::channel();
        let link = link.to_string();
        // macOS hands it over itself. The program `open` would have the whole mail in its command line.
        let _ = self.app.run_on_main_thread(move || {
            let open = || {
                let Some(url) = NSURL::URLWithString(&NSString::from_str(&link)) else { return false };
                let programs = NSWorkspace::sharedWorkspace();
                programs.URLForApplicationToOpenURL(&url).is_some() && programs.openURL(&url)
            };
            let _ = opened.send(careful("desktop", "a link", open) == Some(true));
        });
        answer.await.unwrap_or(false)
    }

    fn copy(&self, text: &str) -> bool {
        let copy = || {
            let clipboard = NSPasteboard::generalPasteboard();
            // Not onto the user's other devices, where the clipboard else goes by itself.
            clipboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
            // Safety: AppKit has this name.
            clipboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
        };
        careful("desktop", "the clipboard", copy) == Some(true)
    }

    async fn place_for_pdf(&self, name: &str) -> Option<Option<PathBuf>> {
        let (chosen, answer) = oneshot::channel();
        let (name, settings) = (name.to_string(), self.settings.clone());
        let _ = self.app.run_on_main_thread(move || {
            careful("desktop", "the save dialog", || ask(&name, settings.get().stealth, chosen));
        });
        // The user takes as long as they like. When the dialog could not be shown, the sender is gone.
        answer.await.ok()
    }

    fn set_stealth(&self, is_on: bool) {
        let _ = self.app.run_on_main_thread(move || {
            careful("desktop", "stealth mode", || OPEN.with_borrow(|open| open.iter().for_each(|dialog| protect(dialog, is_on))));
        });
    }
}

/// Shows the dialog of the system and returns. `chosen` hears what the user has said in it.
fn ask(name: &str, is_hidden: bool, chosen: oneshot::Sender<Option<PathBuf>>) {
    // Only ever called through `run_on_main_thread`.
    let Some(mtm) = MainThreadMarker::new() else { return };
    let dialog = NSSavePanel::savePanel(mtm);
    dialog.setNameFieldStringValue(&NSString::from_str(name));
    // Safety: the system has this type.
    dialog.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypePDF }]));
    dialog.setCanCreateDirectories(true);
    dialog.setExtensionHidden(false);
    protect(&dialog, is_hidden);
    let (chosen, shown) = (Mutex::new(Some(chosen)), dialog.clone());
    let told = RcBlock::new(move |answer: NSModalResponse| {
        let place = || shown.URL().and_then(|url| url.path()).map(|path| PathBuf::from(path.to_string()));
        // Any other answer means that it could not be shown. The sender goes then, and says so.
        let chosen = chosen.lock().unwrap().take().filter(|_| [NSModalResponseOK, NSModalResponseCancel].contains(&answer));
        if let Some(chosen) = chosen {
            let _ = chosen.send((answer == NSModalResponseOK).then(place).flatten());
        }
        OPEN.set(None);
    });
    // Not `runModal`: that would run an event loop inside the one of tauri.
    OPEN.set(Some(dialog.clone()));
    dialog.beginWithCompletionHandler(&told);
    // The app's windows float above all others, and the dialog would come up behind them.
    dialog.setLevel(NSModalPanelWindowLevel);
}
