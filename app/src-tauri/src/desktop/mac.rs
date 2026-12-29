//! The desktop of a Mac.

use super::Desktop;
use crate::objc::careful;
use crate::settings::SettingsStore;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSModalPanelWindowLevel, NSModalResponse, NSModalResponseOK, NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString, NSSavePanel, NSWindowSharingType};
use objc2_foundation::{NSArray, NSString};
use objc2_uniform_type_identifiers::UTTypePDF;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;

pub struct MacDesktop {
    app: AppHandle,
    settings: Arc<SettingsStore>,
}

impl MacDesktop {
    pub fn new(app: AppHandle, settings: Arc<SettingsStore>) -> MacDesktop {
        MacDesktop { app, settings }
    }
}

#[async_trait::async_trait]
impl Desktop for MacDesktop {
    fn open(&self, link: &str) -> bool {
        self.app.opener().open_url(link, None::<&str>).is_ok()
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

    async fn place_for_pdf(&self, name: &str) -> Option<PathBuf> {
        let (chosen, answer) = oneshot::channel();
        let (name, is_hidden) = (name.to_string(), self.settings.get().stealth);
        let _ = self.app.run_on_main_thread(move || {
            careful("desktop", "the save dialog", || ask(&name, is_hidden, chosen));
        });
        // The user takes as long as they like. When the dialog could not be shown, the sender is gone.
        answer.await.ok().flatten()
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
    if is_hidden {
        // As the app's own windows in stealth mode: the name of the file has the title of the meeting.
        dialog.setSharingType(NSWindowSharingType::None);
    }
    let (chosen, shown) = (Mutex::new(Some(chosen)), dialog.clone());
    let told = RcBlock::new(move |answer: NSModalResponse| {
        let place = || shown.URL().and_then(|url| url.path()).map(|path| PathBuf::from(path.to_string()));
        if let Some(chosen) = chosen.lock().unwrap().take() {
            let _ = chosen.send((answer == NSModalResponseOK).then(place).flatten());
        }
    });
    // Not `runModal`: that would run an event loop inside the one of tauri.
    dialog.beginWithCompletionHandler(&told);
    // The app's windows float above all others, and the dialog would come up behind them.
    dialog.setLevel(NSModalPanelWindowLevel);
}
