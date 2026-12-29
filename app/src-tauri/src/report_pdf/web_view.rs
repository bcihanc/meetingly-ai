//! The printer of a Mac. A web view lays the HTML out, in a window that is never shown, and AppKit prints it into a file on A4.
//! It loads nothing from the net and runs no script. No printer is needed, and macOS asks for no permission.
//!
//! This happens in a process of its own, the same executable started with `--print-pdf`. When macOS ends the process of a web
//! view while it is printed, WebKit reads a page that is gone, and AppKit can wait for it for good. The first ends the
//! process that prints, and nothing can catch it. Here it costs one PDF, and not the meeting that is being recorded.

use super::page_numbers::numbered;
use super::Printer;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSPrintInfo, NSPrintJobSavingURL, NSPrintSaveJob, NSPrintingPaginationMode, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSError, NSObject, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_web_kit::{WKNavigation, WKNavigationDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use std::cell::Cell;
use std::ffi::c_void;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// A long report takes a second.
const DONE_WITHIN: Duration = Duration::from_secs(60);
/// A4, in points.
const PAPER: NSSize = NSSize { width: 595.28, height: 841.89 };
/// Left and right, top, and bottom, where the number of the page stands.
const MARGINS: (f64, f64, f64) = (57.0, 54.0, 60.0);

/// With what the process ends that prints, for the log of the app. 0 is a whole PDF.
mod code {
    pub const NO_INPUT: i32 = 2;
    pub const NOT_LAID_OUT: i32 = 3;
    pub const WEB_VIEW_DIED: i32 = 4;
    pub const NOT_PRINTED: i32 = 5;
    pub const TOO_LONG: i32 = 6;
    /// The app has gone.
    pub const NOBODY_WAITS: i32 = 7;
}

pub struct WebPrinter;

#[async_trait::async_trait]
impl Printer for WebPrinter {
    async fn pdf(&self, title: &str, html: String) -> Option<Vec<u8>> {
        let app = std::env::current_exe().ok()?;
        let folder = PrintFolder::new(&std::env::temp_dir()).inspect_err(|e| crate::warn!("pdf", "no folder for it: {e}")).ok()?;
        let file = folder.0.join("report.pdf");
        // One line: JSON has no other line breaks than this.
        let input = [&serde_json::to_vec(&(title, html)).ok()?[..], b"\n"].concat();
        let within = crate::smoke::pdf_ms("IGPT_SMOKE_PDF_WAIT").unwrap_or(DONE_WITHIN);
        print_apart(worker_command(&app, &file), input, within).await.inspect_err(|why| crate::warn!("pdf", "not printed: {why}")).ok()?;
        let pdf = std::fs::read(&file).inspect_err(|e| crate::warn!("pdf", "it is not there: {e}")).ok()?;
        Some(numbered(pdf))
    }
}

/// The report goes over stdin: other users of the computer can read a command line.
fn worker_command(app: &Path, file: &Path) -> Command {
    let mut command = Command::new(app);
    command.arg("--print-pdf").arg(file);
    command
}

/// Whether the process has done it, or how it has ended. It is killed when it takes too long. Its input stays open until then:
/// the end of it tells the process that the app has gone.
async fn print_apart(mut command: Command, input: Vec<u8>, within: Duration) -> Result<(), String> {
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let work = async {
        let mut child = command.spawn()?;
        // `wait` would close it.
        let mut stdin = child.stdin.take();
        if let Some(stdin) = &mut stdin {
            // One that ends before it has read everything says why with its code.
            let _ = stdin.write_all(&input).await;
        }
        child.wait().await
    };
    match tokio::time::timeout(within, work).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(status.to_string()),
        Ok(Err(e)) => Err(format!("no process for it: {e}")),
        Err(_) => Err("it took too long".into()),
    }
}

/// Where the document is written. It is closed to others, because the text of a private meeting stands in it for a moment, and
/// it goes with this.
struct PrintFolder(PathBuf);

/// What its name begins with.
const FOLDER: &str = "meetingly-pdf-";

impl PrintFolder {
    fn new(dir: &Path) -> std::io::Result<PrintFolder> {
        let folder = PrintFolder(dir.join(format!("{FOLDER}{}", uuid::Uuid::new_v4().simple())));
        crate::disk::close_dir(&folder.0)?;
        Ok(folder)
    }
}

impl Drop for PrintFolder {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            crate::warn!("pdf", "its folder could not be removed: {e}");
        }
    }
}

/// Removes what a run of the app has left in this folder when it was killed while it printed. Only one runs at a time.
pub fn remove_left_behind(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(FOLDER) {
            drop(PrintFolder(entry.path()));
        }
    }
}

/// The `--print-pdf <file>` process: title and HTML in one line on stdin, the PDF in the file. Nothing of the app is started.
/// AppKit keeps neither the window nor whom it tells, so nothing here is ever freed: the end of the process does that.
pub fn worker(file: &str) -> ! {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    let Ok((title, html)) = serde_json::from_str::<(String, String)>(&line) else { end(code::NO_INPUT) };
    // Nothing more comes. When the input ends, the app has quit or was killed, and nobody reads the file or takes it away.
    let folder = Path::new(file).parent().map(Path::to_path_buf);
    std::thread::spawn(move || {
        let _ = std::io::stdin().lock().read_to_end(&mut vec![]);
        let _ending = ENDING.lock();
        folder.iter().for_each(|folder| take_away(folder));
        exit_now(code::NOBODY_WAITS)
    });
    std::thread::spawn(|| {
        std::thread::sleep(DONE_WITHIN);
        end(code::TOO_LONG)
    });
    let Some(mtm) = MainThreadMarker::new() else { end(code::NOT_LAID_OUT) };
    let app = NSApplication::sharedApplication(mtm);
    // Not in the Dock, and never in front.
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), PAPER);
    let page = Page::new(Target { title, file: file.into(), is_printing: Cell::new(false) }, mtm);
    // SAFETY: the methods with the arguments that they declare, on the main thread. The delegate, the window and with it the
    // web view stay until the process ends.
    let window = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        configuration.defaultWebpagePreferences().setAllowsContentJavaScript(false);
        let web = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration);
        web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*page)));
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, true);
        window.setContentView(Some(&web));
        web.loadHTMLString_baseURL(&NSString::from_str(&html), None);
        window
    };
    std::mem::forget((page, window));
    app.run();
    end(code::NOT_PRINTED)
}

/// Held by whoever ends the process, so that nobody else ends it before the file is away.
static ENDING: Mutex<()> = Mutex::new(());

fn end(code: i32) -> ! {
    let _ending = ENDING.lock();
    exit_now(code)
}

/// Removes the folder of a document that nobody waits for, while AppKit may still write into it. Only one that the app has made:
/// somebody can start this process by hand, with a file of their own.
fn take_away(folder: &Path) {
    let is_ours = folder.file_name().is_some_and(|name| name.to_string_lossy().starts_with(FOLDER));
    for _ in 0..10 {
        if !is_ours || std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
    }
}

/// At once, without what `exit` still takes down while the threads of AppKit and WebKit run.
fn exit_now(code: i32) -> ! {
    unsafe extern "C" {
        fn _exit(code: i32) -> !;
    }
    // SAFETY: a number.
    unsafe { _exit(code) }
}

define_class!(
    /// Hears of the end of the printing, on the thread that prints.
    // SAFETY: NSObject asks nothing of a class under it, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "MeetinglyPrintingEnd"]
    struct End;

    impl End {
        #[unsafe(method(printOperation:didRun:context:))]
        fn did_run(&self, _operation: &AnyObject, has_worked: Bool, _context: *mut c_void) {
            let code = if has_worked.as_bool() { 0 } else { code::NOT_PRINTED };
            // Behind the news that the process of the web view has died, if there is any: then pages can be empty.
            DispatchQueue::main().exec_async(move || end(code));
        }
    }
);

struct Target {
    title: String,
    file: PathBuf,
    is_printing: Cell<bool>,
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
            if !self.ivars().is_printing.replace(true) {
                print(web, self.ivars());
            }
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, _error: &NSError) {
            end(code::NOT_LAID_OUT)
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_not_begin(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, _error: &NSError) {
            end(code::NOT_LAID_OUT)
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn has_died(&self, _web: &WKWebView) {
            end(code::WEB_VIEW_DIED)
        }
    }
);

impl Page {
    fn new(target: Target, mtm: MainThreadMarker) -> Retained<Page> {
        let this = Page::alloc(mtm).set_ivars(target);
        // SAFETY: the initialiser of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

/// Prints what the web view shows into a file. No dialog appears.
fn print(web: &WKWebView, target: &Target) {
    let Some(window) = web.window() else { end(code::NOT_LAID_OUT) };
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
    // SAFETY: as above. AppKit has these two names, and the second one takes a URL. The selector is the one of `End`, which is
    // never freed.
    unsafe {
        info.setJobDisposition(NSPrintSaveJob);
        info.dictionary().setObject_forKey(&url(&target.file), ProtocolObject::from_ref(NSPrintJobSavingURL));
        let operation = web.printOperationWithPrintInfo(&info);
        operation.setShowsPrintPanel(false);
        operation.setShowsProgressPanel(false);
        // The web view answers on the main thread while it is printed.
        operation.setCanSpawnSeparateThread(true);
        operation.setJobTitle(Some(&NSString::from_str(&target.title)));
        let told: Retained<End> = msg_send![super(End::alloc().set_ivars(())), init];
        let told = &*Retained::into_raw(told);
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(&window, Some(told), Some(sel!(printOperation:didRun:context:)), std::ptr::null_mut());
    }
    if let Some(after) = crate::smoke::pdf_ms("IGPT_SMOKE_PDF_KILL") {
        kill_page(web, after);
    }
}

fn url(file: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()))
}

/// Ends the process that lays the page out, as macOS may do at any time. Only for a smoke run.
fn kill_page(web: &WKWebView, after: Duration) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: a method of WebKit's own tests without arguments, which gives the number of the process.
    let pid: i32 = unsafe { msg_send![web, _webProcessIdentifier] };
    std::thread::spawn(move || {
        std::thread::sleep(after);
        if pid > 1 {
            // SAFETY: a number and a signal.
            unsafe { kill(pid, 9) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn shell(script: &str, within: u64) -> Result<(), String> {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        let line = [&vec![b'x'; 300_000][..], b"\n"].concat();
        print_apart(command, line, Duration::from_millis(within)).await
    }

    /// WebKit and AppKit can crash or hang while they print. The app goes on, whatever becomes of their process.
    #[tokio::test]
    async fn a_printer_that_crashes_or_hangs_costs_only_its_pdf() {
        assert_eq!(shell("head -n 1 > /dev/null", 5000).await, Ok(()));
        assert!(shell("kill -SEGV $$", 5000).await.unwrap_err().contains("signal"));
        assert!(shell("exit 4", 5000).await.unwrap_err().contains('4'), "also without reading what it gets");
        let began = std::time::Instant::now();
        assert_eq!(shell("head -n 1 > /dev/null; sleep 20", 100).await, Err("it took too long".into()));
        assert!(began.elapsed() < Duration::from_secs(2));
        assert!(print_apart(Command::new("/gone"), vec![], DONE_WITHIN).await.is_err());
    }

    /// The end of its input is how the process hears that the app has gone, so it must not end while the app waits.
    #[tokio::test]
    async fn the_input_of_the_printer_stays_open_while_somebody_waits() {
        let still_reads = "exec 3<&0; cat <&3 > /dev/null & reader=$!; sleep 0.3; kill $reader";
        assert_eq!(shell(still_reads, 5000).await, Ok(()));
    }

    #[test]
    fn a_document_that_nobody_waits_for_goes_and_no_folder_of_somebody_else() {
        let dir = crate::test_dir::test_dir("print-left");
        let (ours, theirs) = (dir.join("meetingly-pdf-1"), dir.join("Documents"));
        for folder in [&ours, &theirs] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("report.pdf"), "private").unwrap();
            take_away(folder);
        }
        assert_eq!((ours.exists(), theirs.join("report.pdf").exists()), (false, true));
        take_away(&ours);
    }

    #[test]
    fn the_command_line_has_no_word_of_the_report() {
        let command = worker_command(Path::new("meetingly"), Path::new("/tmp/meetingly-pdf-1/report.pdf"));
        assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), ["--print-pdf", "/tmp/meetingly-pdf-1/report.pdf"]);
    }

    #[test]
    fn what_a_killed_run_has_left_goes_at_the_next_start() {
        let dir = crate::test_dir::test_dir("print");
        std::fs::create_dir_all(dir.join("meetingly-smoke-pdf-1")).unwrap();
        let left = std::mem::ManuallyDrop::new(PrintFolder::new(&dir).unwrap());
        std::fs::write(left.0.join("report.pdf"), "private").unwrap();
        {
            let folder = PrintFolder::new(&dir).unwrap();
            assert!(folder.0.exists());
        }
        remove_left_behind(&dir);
        let there: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(there, ["meetingly-smoke-pdf-1"], "nothing but its own");
        remove_left_behind(&dir.join("gone"));
    }
}
