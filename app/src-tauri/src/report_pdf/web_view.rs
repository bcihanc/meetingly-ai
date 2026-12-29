//! The printer of a Mac. A web view of our own, in a window that is never shown, lays the HTML out, and AppKit prints it into
//! a file on A4. It loads nothing from the net and runs no script. No printer is needed, and macOS asks for no permission.
//!
//! Everything here belongs to the main thread, but the printing itself runs on a thread that AppKit makes, and says there
//! when it is done.

use super::page_numbers::numbered;
use super::Printer;
use crate::objc::careful;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBackingStoreType, NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob, NSPrintingPaginationMode, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSError, NSObject, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_web_kit::{WKNavigation, WKNavigationDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;
use tokio::sync::oneshot;

/// A long report takes a second.
const DONE_WITHIN: Duration = Duration::from_secs(60);
/// A4, in points.
const PAPER: NSSize = NSSize { width: 595.28, height: 841.89 };
/// Left and right, top, and bottom, where the number of the page stands.
const MARGINS: (f64, f64, f64) = (57.0, 54.0, 60.0);

pub struct WebPrinter {
    app: AppHandle,
}

impl WebPrinter {
    pub fn new(app: AppHandle) -> WebPrinter {
        WebPrinter { app }
    }
}

#[async_trait::async_trait]
impl Printer for WebPrinter {
    async fn pdf(&self, title: &str, html: String) -> Option<Vec<u8>> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        // Closed to others. The text of a private meeting stands in it for a moment.
        let folder = std::env::temp_dir().join(format!("meetingly-pdf-{}", uuid::Uuid::new_v4().simple()));
        crate::disk::close_dir(&folder).inspect_err(|e| crate::warn!("pdf", "no folder for it: {e}")).ok()?;
        let file = folder.join("report.pdf");

        let (done, is_done) = oneshot::channel();
        let (title, target) = (title.to_string(), file.clone());
        let begin = move || {
            careful("pdf", "the web view", || begin(number, &title, &html, target, Done(Mutex::new(Some(done)))));
        };
        let _ = self.app.run_on_main_thread(begin);
        let is_done = tokio::time::timeout(DONE_WITHIN, is_done).await;
        let _ = self.app.run_on_main_thread(move || {
            careful("pdf", "the end of the web view", || JOBS.with_borrow_mut(|jobs| jobs.remove(&number)));
        });
        let pdf = match is_done {
            Ok(Ok(true)) => std::fs::read(&file).inspect_err(|e| crate::warn!("pdf", "it is not there: {e}")).ok(),
            Ok(_) => None,
            Err(_) => {
                crate::warn!("pdf", "not done within {} s", DONE_WITHIN.as_secs());
                None
            }
        };
        let _ = std::fs::remove_dir_all(&folder);
        Some(numbered(pdf?))
    }
}

/// Tells once whether it has worked.
struct Done(Mutex<Option<oneshot::Sender<bool>>>);

impl Done {
    fn tell(&self, worked: bool) {
        if let Some(done) = self.0.lock().unwrap().take() {
            let _ = done.send(worked);
        }
    }
}

/// What has to stay until the document is printed.
struct Job {
    _window: Retained<NSWindow>,
    /// The web view does not keep it.
    _page: Retained<Page>,
}

thread_local! {
    /// On the main thread.
    static JOBS: RefCell<HashMap<u64, Job>> = RefCell::default();
}

define_class!(
    /// Hears of the end of the printing, on the thread that prints.
    // SAFETY: NSObject asks nothing of a class under it, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "MeetinglyPrintingEnd"]
    #[ivars = Done]
    struct End;

    impl End {
        #[unsafe(method(printOperation:didRun:context:))]
        fn did_run(&self, _operation: &AnyObject, worked: Bool, _context: *mut c_void) {
            if !worked.as_bool() {
                crate::warn!("pdf", "AppKit has not printed it");
            }
            self.ivars().tell(worked.as_bool());
        }
    }
);

impl End {
    fn new(done: Done) -> Retained<End> {
        let this = End::alloc().set_ivars(done);
        // SAFETY: the initialiser of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

struct Target {
    title: String,
    file: PathBuf,
    end: Retained<End>,
}

define_class!(
    /// Hears when the page is there, and prints it.
    // SAFETY: as above.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MeetinglyPrintedPage"]
    #[ivars = Target]
    struct Page;

    unsafe impl NSObjectProtocol for Page {}

    unsafe impl WKNavigationDelegate for Page {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            if careful("pdf", "printing", || print(web, self.ivars())).is_none() {
                self.ivars().end.ivars().tell(false);
            }
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(error.code());
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_not_begin(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(error.code());
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn has_crashed(&self, _web: &WKWebView) {
            self.failed(0);
        }
    }
);

impl Page {
    fn new(target: Target, mtm: MainThreadMarker) -> Retained<Page> {
        let this = Page::alloc(mtm).set_ivars(target);
        // SAFETY: the initialiser of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn failed(&self, code: isize) {
        crate::warn!("pdf", "the page was not laid out: error {code}");
        self.ivars().end.ivars().tell(false);
    }
}

/// Loads the page into a new web view. It is printed when it is there.
fn begin(number: u64, title: &str, html: &str, file: PathBuf, done: Done) {
    // Only ever called through `run_on_main_thread`.
    let Some(mtm) = MainThreadMarker::new() else { return };
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), PAPER);
    let page = Page::new(Target { title: title.into(), file, end: End::new(done) }, mtm);
    // SAFETY: the methods with the arguments that they declare, on the main thread. The delegate stays as long as the window.
    let window = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        configuration.defaultWebpagePreferences().setAllowsContentJavaScript(false);
        let web = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration);
        web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*page)));
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, true);
        // Its owner here lets go of it, and not AppKit once more.
        window.setReleasedWhenClosed(false);
        window.setContentView(Some(&web));
        web.loadHTMLString_baseURL(&NSString::from_str(html), None);
        window
    };
    JOBS.with_borrow_mut(|jobs| jobs.insert(number, Job { _window: window, _page: page }));
}

/// Prints what the web view shows into a file. No dialog appears.
fn print(web: &WKWebView, target: &Target) {
    let Some(window) = web.window() else { return target.end.ivars().tell(false) };
    let info = NSPrintInfo::new();
    info.setPaperSize(PAPER);
    let (side, top, bottom) = MARGINS;
    info.setLeftMargin(side);
    info.setRightMargin(side);
    info.setTopMargin(top);
    info.setBottomMargin(bottom);
    info.setHorizontallyCentered(false);
    info.setVerticallyCentered(false);
    info.setHorizontalPagination(NSPrintingPaginationMode::Automatic);
    info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
    // SAFETY: as above. AppKit has these two names, and the second one takes a URL. The selector is the one of `End`, which
    // `Page` keeps until the job is taken away.
    unsafe {
        info.setJobDisposition(NSPrintSaveJob);
        info.dictionary().setObject_forKey(&url(&target.file), ProtocolObject::from_ref(NSPrintJobSavingURL));
        let operation: Retained<NSPrintOperation> = web.printOperationWithPrintInfo(&info);
        operation.setShowsPrintPanel(false);
        operation.setShowsProgressPanel(false);
        // The web view answers on the main thread while it is printed.
        operation.setCanSpawnSeparateThread(true);
        operation.setJobTitle(Some(&NSString::from_str(&target.title)));
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(&window, Some(&target.end), Some(sel!(printOperation:didRun:context:)), std::ptr::null_mut());
    }
}

fn url(file: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()))
}
