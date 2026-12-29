//! The windows of this Mac, the choice of windows that macOS has, and the stream of one of them, with ScreenCaptureKit.
//!
//! Everything in here can make macOS ask the user, so no test runs it: they run what stands before and behind it. For that
//! reason nothing is decided here.
//!
//! macOS asks for the permission in the app's name, and again every month. A window that is captured this way is whole also
//! when others lie on it. This app's own windows are left out by the filter of a screen, because the protection of stealth
//! mode (`sharingType`) may mean nothing to ScreenCaptureKit any more (`set_stealth` in windows.rs).

use super::{Clock, Part, Screen, Size, Source, Stopped, Why, WindowInfo};
use crate::film::{told, Film};
use crate::objc::careful;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_foundation::{CFArray, CFRetained};
use objc2_core_graphics::{kCGColorBlack, kCGColorSpaceSRGB, kCGDisplayStreamYCbCrMatrix_ITU_R_709_2, CGColor, CGWindowListCreateDescriptionFromArray};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSNumber, NSOperatingSystemVersion, NSProcessInfo, NSString};
use objc2_screen_capture_kit::*;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

/// How long macOS may take for an answer. It can also give none.
const LIMIT: Duration = Duration::from_secs(20);
const PICTURES_A_SECOND: i32 = 10;

fn is_at_least(major: isize, minor: isize) -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion { majorVersion: major, minorVersion: minor, patchVersion: 0 })
}

/// Older ones do not say which window or which of several screens the user has chosen, nor that a window was closed.
pub fn is_possible() -> bool {
    is_at_least(15, 2)
}

/// An object of ScreenCaptureKit that goes to another thread.
struct Held<T>(T);

// Safety: what is held here is not changed after it was made, or may be used from any thread, as a stream may.
unsafe impl<T> Send for Held<T> {}
unsafe impl<T> Sync for Held<T> {}

/// A function for a completion handler, and the answer that it is called with. None when that does not come in time.
fn answer<T: Send>() -> (impl Fn(T), impl Future<Output = Option<T>> + Send) {
    let (give, given) = oneshot::channel();
    let give = Mutex::new(Some(give));
    let gives = move |answer| {
        if let Some(give) = give.lock().unwrap().take() {
            let _ = give.send(answer);
        }
    };
    (gives, async { tokio::time::timeout(LIMIT, given).await.ok()?.ok() })
}

fn why(error: Option<&NSError>) -> Why {
    let Some(error) = error else { return Why::Failed };
    // Safety: the name of the domain is a constant.
    if unsafe { &*error.domain() != SCStreamErrorDomain } {
        return Why::Failed;
    }
    match SCStreamErrorCode(error.code()) {
        SCStreamErrorCode::UserDeclined => Why::Denied,
        SCStreamErrorCode::UserStopped => Why::ByUser,
        _ => Why::Failed,
    }
}

async fn content() -> Result<Held<Retained<SCShareableContent>>, Why> {
    let (gives, given) = answer();
    careful("screen", "asking for the windows", || {
        let done = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
            // Safety: macOS gives one of both, and nil for the other.
            let (content, error) = unsafe { (Retained::retain(content), error.as_ref()) };
            gives(content.map(Held).ok_or_else(|| {
                crate::warn!("screen", "macOS gives no windows: {}", told(error));
                why(error)
            }));
        });
        // Safety: the block is copied. No desktop, and also the windows that are not on the screen now.
        unsafe { SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true, false, &done) };
    });
    given.await.unwrap_or(Err(Why::Failed))
}

fn info(window: &SCWindow) -> Option<WindowInfo> {
    // Safety: these only look. A window can have no program, and then nobody has a call in it.
    unsafe {
        let program = window.owningApplication()?;
        let size = window.frame().size;
        Some(WindowInfo {
            id: window.windowID(),
            bundle: program.bundleIdentifier().to_string(),
            title: window.title().map(|title| title.to_string()).unwrap_or_default(),
            width: size.width,
            height: size.height,
            is_on_screen: window.isOnScreen(),
        })
    }
}

/// Whether the window server still knows this window, also hidden or minimized. A stream of a window that was closed does
/// not end by itself: it only sends nothing any more.
fn is_there(window: u32) -> bool {
    let mut ids = [window as usize as *const std::ffi::c_void];
    // Safety: this list holds plain numbers, as this function wants it, so nothing is retained.
    let known = unsafe {
        let ids = CFArray::new(None, ids.as_mut_ptr(), 1, std::ptr::null());
        CGWindowListCreateDescriptionFromArray(ids.as_deref())
    };
    // No list at all says nothing about the window.
    known.is_none_or(|known| known.count() > 0)
}

pub struct MacScreen;

#[async_trait::async_trait]
impl Screen for MacScreen {
    async fn windows(&self) -> Result<Vec<WindowInfo>, Why> {
        let content = content().await?;
        // Safety: it only looks. Menus, notices and the like are in other layers.
        let list = || autoreleasepool(|_| unsafe { content.0.windows().iter().filter(|window| window.windowLayer() == 0).filter_map(|window| info(&window)).collect() });
        careful("screen", "reading the windows", list).ok_or(Why::Failed)
    }

    async fn choose(&self) -> Result<Option<Source>, Why> {
        let (gives, given) = oneshot::channel();
        let choice = Choice::show(gives);
        let filter = given.await.map_err(|_| Why::Failed)??;
        Ok(filter.map(|filter| Source::Chosen(Arc::new(Chosen { filter, _choice: choice }))))
    }

    async fn start(&self, source: &Source, size: Option<Size>, file: &Path, clock: Clock, stopped: Stopped) -> Result<Box<dyn Part>, Why> {
        let picked = picked(source).await?;
        let stopped = Arc::new(stopped);
        // Safety: these only look.
        let its_size = || unsafe {
            let (points, scale) = (picked.filter.0.contentRect().size, f64::from(picked.filter.0.pointPixelScale()));
            Size::of(points.width * scale, points.height * scale)
        };
        let size = match size {
            Some(size) => size,
            None => careful("screen", "measuring a window", its_size).ok_or(Why::Failed)?,
        };
        let broken = stopped.clone();
        let film = Film::begin(file, size, clock, move || broken(Why::Failed)).map_err(|e| {
            crate::warn!("screen", "a part of a picture could not begin: {e}");
            Why::Failed
        })?;
        let (gives, given) = answer();
        let stream = careful("screen", "starting a stream", || Stream::start(&picked, size, film.projector(), stopped, gives)).ok_or(Why::Failed)??;
        // Whatever fails from here on ends the stream, and the film leaves nothing behind.
        given.await.unwrap_or(Err(Why::Failed))?;
        Ok(Box::new(MacPart { film, stream, size, window: picked.window }))
    }
}

/// What is captured: a window by its number, or a screen.
struct Picked {
    filter: Held<Retained<SCContentFilter>>,
    is_screen: bool,
    window: Option<u32>,
}

async fn picked(source: &Source) -> Result<Picked, Why> {
    match source {
        Source::Window(id) => {
            let content = content().await?;
            // Safety: the window is from macOS.
            let filter = || unsafe {
                let window = content.0.windows().iter().find(|window| window.windowID() == *id)?;
                Some(Held(SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)))
            };
            let filter = careful("screen", "looking for a window", filter).ok_or(Why::Failed)?.ok_or(Why::Closed)?;
            Ok(Picked { filter, is_screen: false, window: Some(*id) })
        }
        Source::Chosen(chosen) => {
            let filter = &chosen.downcast_ref::<Chosen>().ok_or(Why::Failed)?.filter;
            // Safety: these only look.
            if unsafe { filter.0.style() } == SCShareableContentStyle::Display {
                let content = content().await?;
                let filter = careful("screen", "leaving this app out", || without_us(&filter.0, &content.0)).flatten().ok_or(Why::Failed)?;
                return Ok(Picked { filter: Held(filter), is_screen: true, window: None });
            }
            let window = || unsafe { filter.0.includedWindows().firstObject().map(|window| window.windowID()) };
            let window = careful("screen", "looking at a window", window).flatten();
            if window.is_none() {
                // Then only the stream can tell that it was closed.
                crate::warn!("screen", "macOS does not say which window was chosen");
            }
            Ok(Picked { filter: Held(filter.0.clone()), is_screen: false, window })
        }
    }
}

/// The same screen without the windows of this app, also those that open later. None when that is not certain: then there
/// is no picture at all.
fn without_us(chosen: &SCContentFilter, content: &SCShareableContent) -> Option<Retained<SCContentFilter>> {
    // Safety: everything in here is from macOS.
    unsafe {
        let displays = content.displays();
        let display = if displays.len() == 1 { displays.firstObject() } else { chosen.includedDisplays().firstObject() };
        let Some(display) = display else {
            crate::warn!("screen", "macOS does not say which of {} screens was chosen", displays.len());
            return None;
        };
        let us: Vec<_> = content.applications().iter().filter(|program| program.processID() == std::process::id() as i32).collect();
        if us.is_empty() {
            crate::warn!("screen", "this app is not in the list of programs, so it cannot be left out");
            return None;
        }
        let us = NSArray::from_retained_slice(&us);
        Some(SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(SCContentFilter::alloc(), &display, &us, &NSArray::new()))
    }
}

/// What the user has chosen. macOS shows this app as one that shares as long as its choice is active, so that ends with it.
struct Chosen {
    filter: Held<Retained<SCContentFilter>>,
    _choice: Choice,
}

type Answer = Result<Option<Held<Retained<SCContentFilter>>>, Why>;

/// The choice of windows, on the screen from `show` on. It goes when this is dropped.
struct Choice(Arc<Held<Retained<Observer>>>);

impl Choice {
    fn show(gives: oneshot::Sender<Answer>) -> Choice {
        let observer = Arc::new(Held(Observer::new(gives)));
        let shown = observer.clone();
        DispatchQueue::main().exec_async(move || {
            let shown = &shown.0;
            // Safety: this is the main thread, and the picker is the one that all of the app has.
            let is_shown = careful("screen", "showing the choice of windows", || unsafe {
                let settings = SCContentSharingPickerConfiguration::new();
                settings.setAllowedPickerModes(SCContentSharingPickerMode::SingleWindow | SCContentSharingPickerMode::SingleDisplay);
                settings.setAllowsChangingSelectedContent(false);
                if let Some(us) = NSBundle::mainBundle().bundleIdentifier() {
                    settings.setExcludedBundleIDs(&NSArray::from_retained_slice(&[us]));
                }
                let picker = SCContentSharingPicker::sharedPicker();
                picker.setDefaultConfiguration(&settings);
                picker.addObserver(ProtocolObject::from_ref(&**shown));
                picker.setActive(true);
                picker.present();
            });
            if is_shown.is_none() {
                shown.gives(Err(Why::Failed));
            }
        });
        Choice(observer)
    }
}

impl Drop for Choice {
    fn drop(&mut self) {
        let observer = self.0.clone();
        // After `show`, which waits in the same line.
        DispatchQueue::main().exec_async(move || {
            // Safety: as in `show`.
            careful("screen", "closing the choice of windows", || unsafe {
                let picker = SCContentSharingPicker::sharedPicker();
                picker.removeObserver(ProtocolObject::from_ref(&*observer.0));
                picker.setActive(false);
            });
        });
    }
}

define_class!(
    // Safety: NSObject wants nothing of its subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Mutex<Option<oneshot::Sender<Answer>>>]
    struct Observer;

    unsafe impl NSObjectProtocol for Observer {}

    unsafe impl SCContentSharingPickerObserver for Observer {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        unsafe fn left(&self, _: &SCContentSharingPicker, _: Option<&SCStream>) {
            self.gives(Ok(None));
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        unsafe fn chosen(&self, _: &SCContentSharingPicker, filter: &SCContentFilter, _: Option<&SCStream>) {
            self.gives(Ok(Some(Held(objc2::Message::retain(filter)))));
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        unsafe fn failed(&self, error: &NSError) {
            crate::warn!("screen", "macOS does not show its choice of windows: {}", told(Some(error)));
            self.gives(Err(why(Some(error))));
        }
    }
);

impl Observer {
    fn new(gives: oneshot::Sender<Answer>) -> Retained<Observer> {
        let this = Self::alloc().set_ivars(Mutex::new(Some(gives)));
        // Safety: init of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    /// Only the first answer counts: macOS can send more while the choice is active.
    fn gives(&self, answer: Answer) {
        if let Some(gives) = self.ivars().lock().unwrap().take() {
            let _ = gives.send(answer);
        }
    }
}

fn configuration(size: Size, is_screen: bool) -> Retained<SCStreamConfiguration> {
    // Safety: the header calls some of these "assign", so what they get must live for ever, as constants do.
    unsafe {
        let settings = SCStreamConfiguration::new();
        settings.setWidth(size.width as usize);
        settings.setHeight(size.height as usize);
        // The picture keeps its size, and the window is fitted in, also when it grows or shrinks.
        settings.setScalesToFit(true);
        settings.setPreservesAspectRatio(true);
        if let Some(black) = CGColor::constant_color(Some(kCGColorBlack)) {
            settings.setBackgroundColor(&black);
        }
        settings.setMinimumFrameInterval(CMTime::new(1, PICTURES_A_SECOND));
        // As the film is written, so that nothing is converted twice.
        settings.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        settings.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
        settings.setColorSpaceName(kCGColorSpaceSRGB);
        settings.setIgnoreShadowsSingleWindow(true);
        // On a screen somebody points at things. Over a window it is mostly on its way to another one.
        settings.setShowsCursor(is_screen);
        // The sound comes from audio_capture.rs.
        settings.setCapturesAudio(false);
        settings.setCaptureMicrophone(false);
        settings
    }
}

fn status_of(sample: &CMSampleBuffer) -> Option<SCFrameStatus> {
    // Safety: the header says of what the list of attachments is, and it lives as long as `about`.
    unsafe {
        let about = sample.sample_attachments_array(false)?;
        let about = &*CFRetained::as_ptr(&about).as_ptr().cast::<NSArray<NSDictionary<NSString, AnyObject>>>();
        let status = about.firstObject()?.objectForKey(SCStreamFrameInfoStatus)?.downcast::<NSNumber>().ok()?;
        Some(SCFrameStatus(status.integerValue()))
    }
}

/// The picture in what a stream sends, unless macOS says that nothing has changed, or that the window is not to be seen
/// now. The first one of a stream is `Started`, and of a window that stands still it is the only one.
fn picture_in(sample: &CMSampleBuffer) -> Option<CFRetained<CVPixelBuffer>> {
    match status_of(sample) {
        Some(SCFrameStatus::Idle | SCFrameStatus::Blank | SCFrameStatus::Suspended | SCFrameStatus::Stopped) => None,
        // Safety: it only looks.
        _ => unsafe { sample.image_buffer() },
    }
}

/// What a stream has sent: how often each status came, and how often with a picture. For the log: when there is no picture,
/// nothing else says why.
#[derive(Default)]
struct Sent(BTreeMap<&'static str, (u32, u32)>);

impl Sent {
    fn count(&mut self, sample: &CMSampleBuffer) {
        let status = match status_of(sample) {
            Some(SCFrameStatus::Complete) => "complete",
            Some(SCFrameStatus::Idle) => "idle",
            Some(SCFrameStatus::Blank) => "blank",
            Some(SCFrameStatus::Suspended) => "suspended",
            Some(SCFrameStatus::Started) => "started",
            Some(SCFrameStatus::Stopped) => "stopped",
            Some(_) => "unknown",
            None => "without a status",
        };
        let (all, with_picture) = self.0.entry(status).or_default();
        *all += 1;
        // Safety: it only looks.
        *with_picture += u32::from(unsafe { sample.image_buffer() }.is_some());
    }
}

impl std::fmt::Display for Sent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("nothing");
        }
        for (n, (status, (all, with_picture))) in self.0.iter().enumerate() {
            let (comma, what) = if n == 0 { ("", " with a picture") } else { (", ", "") };
            write!(f, "{comma}{all} {status} ({with_picture}{what})")?;
        }
        Ok(())
    }
}

struct Outlet {
    sent: Arc<Mutex<Sent>>,
    picture: Box<dyn Fn(&CVPixelBuffer) + Send + Sync>,
    stopped: Arc<Stopped>,
    is_screen: bool,
}

define_class!(
    // Safety: NSObject wants nothing of its subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Outlet]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl SCStreamOutput for Receiver {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn picture(&self, _: &SCStream, sample: &CMSampleBuffer, _: SCStreamOutputType) {
            self.ivars().sent.lock().unwrap().count(sample);
            if let Some(picture) = picture_in(sample) {
                (self.ivars().picture)(&picture);
            }
        }
    }

    unsafe impl SCStreamDelegate for Receiver {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stopped(&self, _: &SCStream, error: &NSError) {
            crate::info!("screen", "macOS has ended a stream: {}", told(Some(error)));
            (self.ivars().stopped)(why(Some(error)));
        }

        /// Of a screen it would only say that it is empty.
        #[unsafe(method(streamDidBecomeInactive:))]
        unsafe fn inactive(&self, _: &SCStream) {
            if !self.ivars().is_screen {
                (self.ivars().stopped)(Why::Closed);
            }
        }
    }
);

impl Receiver {
    fn new(outlet: Outlet) -> Retained<Receiver> {
        let this = Self::alloc().set_ivars(outlet);
        // Safety: init of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

/// A stream that runs, or is about to. Dropped, it ends.
struct Stream {
    stream: Held<Retained<SCStream>>,
    /// The headers do not say that the stream keeps these.
    receiver: Held<Retained<Receiver>>,
    queue: DispatchRetained<DispatchQueue>,
    sent: Arc<Mutex<Sent>>,
}

impl Stream {
    fn start(picked: &Picked, size: Size, picture: impl Fn(&CVPixelBuffer) + Send + Sync + 'static, stopped: Arc<Stopped>, started: impl Fn(Result<(), Why>) + 'static) -> Result<Stream, Why> {
        let sent = Arc::<Mutex<Sent>>::default();
        let receiver = Receiver::new(Outlet { sent: sent.clone(), picture: Box::new(picture), stopped, is_screen: picked.is_screen });
        let done = RcBlock::new(move |error: *mut NSError| {
            // Safety: it is an error or nil.
            started(match unsafe { error.as_ref() } {
                None => Ok(()),
                Some(error) => {
                    crate::warn!("screen", "macOS does not begin a stream: {}", told(Some(error)));
                    Err(why(Some(error)))
                }
            });
        });
        // Safety: all of these are made here or by macOS, and the block is copied. The queue does one thing at a time.
        unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &picked.filter.0, &configuration(size, picked.is_screen), Some(ProtocolObject::from_ref(&*receiver)));
            let queue = DispatchQueue::new("screen-recorder", None);
            stream.addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*receiver), SCStreamOutputType::Screen, Some(&queue)).map_err(|e| why(Some(&e)))?;
            stream.startCaptureWithCompletionHandler(Some(&done));
            Ok(Stream { stream: Held(stream), receiver: Held(receiver), queue, sent })
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // It can still send something until it has ended, so everything stays until then.
        let all = (self.stream.0.clone(), self.receiver.0.clone(), self.queue.clone());
        let done = RcBlock::new(move |_: *mut NSError| {
            let _ = &all;
        });
        // Safety: the block is copied. A stream that has ended by itself answers with an error, which says nothing new.
        careful("screen", "ending a stream", || unsafe { self.stream.0.stopCaptureWithCompletionHandler(Some(&done)) });
    }
}

struct MacPart {
    film: Film,
    stream: Stream,
    size: Size,
    window: Option<u32>,
}

#[async_trait::async_trait]
impl Part for MacPart {
    fn size(&self) -> Size {
        self.size
    }

    fn is_there(&self) -> bool {
        self.window.is_none_or(is_there)
    }

    fn has_picture(&self) -> bool {
        self.film.has_picture()
    }

    async fn end(self: Box<Self>, black: bool) -> Option<u64> {
        let MacPart { film, stream, .. } = *self;
        let sent = stream.sent.clone();
        drop(stream);
        let length = film.end(black).await;
        crate::info!("screen", "for a part of {} ms macOS has sent: {}", length.unwrap_or(0), sent.lock().unwrap());
        length
    }
}

#[cfg(test)]
mod tests {
    //! Nothing in here may reach the screen: no list of windows, no choice, no stream.

    use super::*;
    use objc2::ClassType;
    use objc2_core_media::{kCMTimeInvalid, CMSampleTimingInfo, CMVideoFormatDescriptionCreateForImageBuffer};
    use objc2_core_video::CVPixelBufferCreate;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    extern "C" {
        /// objc2 has it only with a feature that nobody else needs.
        fn CMSampleBufferCreateReady(allocator: *const c_void, data: *const c_void, format: *const c_void, samples: isize, timings: isize, timing: *const CMSampleTimingInfo, sizes: isize, size: *const c_void, sample: *mut *mut CMSampleBuffer) -> i32;
    }

    /// What a stream would send, with this status.
    fn sample(status: Option<SCFrameStatus>, with_picture: bool) -> CFRetained<CMSampleBuffer> {
        unsafe {
            let (mut picture, mut format, mut sample) = (std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut());
            let mut timing = CMSampleTimingInfo { duration: kCMTimeInvalid, presentationTimeStamp: CMTime::new(0, 1000), decodeTimeStamp: kCMTimeInvalid };
            if with_picture {
                CVPixelBufferCreate(None, 16, 16, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, None, NonNull::from(&mut picture));
                let picture = CFRetained::from_raw(NonNull::new(picture).unwrap());
                CMVideoFormatDescriptionCreateForImageBuffer(None, &picture, NonNull::from(&mut format));
                let format = CFRetained::from_raw(NonNull::new(format.cast_mut()).unwrap());
                CMSampleBuffer::create_ready_with_image_buffer(None, &picture, &format, NonNull::from(&mut timing), NonNull::from(&mut sample));
            } else {
                let none = std::ptr::null();
                CMSampleBufferCreateReady(none, none, none, 1, 1, &timing, 0, none, &mut sample);
            }
            let sample = CFRetained::from_raw(NonNull::new(sample).unwrap());
            if let Some(status) = status {
                let about = sample.sample_attachments_array(true).unwrap();
                let about = &*CFRetained::as_ptr(&about).as_ptr().cast::<NSArray<NSObject>>();
                let status = NSNumber::new_isize(status.0);
                let _: () = msg_send![&*about.firstObject().unwrap(), setObject: &*status, forKey: SCStreamFrameInfoStatus];
            }
            sample
        }
    }

    use SCFrameStatus as Is;

    #[test]
    fn every_new_picture_is_taken_also_the_first_one_of_a_window_that_stands_still() {
        // "Started" is the first one of a stream (SCStream.h). When nothing moves, it is the only one.
        for new in [Some(Is::Complete), Some(Is::Started), None] {
            assert!(picture_in(&sample(new, true)).is_some(), "{new:?}");
            assert!(picture_in(&sample(new, false)).is_none(), "{new:?}");
        }
        for nothing_new in [Is::Idle, Is::Blank, Is::Suspended, Is::Stopped] {
            assert!(picture_in(&sample(Some(nothing_new), true)).is_none(), "{nothing_new:?}");
        }
    }

    /// When the first real call has no picture, these numbers are all that says why.
    #[test]
    fn the_log_says_what_came_in_numbers_and_kinds() {
        let mut sent = Sent::default();
        assert_eq!(sent.to_string(), "nothing");
        for (status, with_picture, times) in [(Some(Is::Idle), false, 3), (Some(Is::Started), true, 1), (Some(Is::Complete), true, 2), (Some(Is::Complete), false, 1), (None, true, 1), (Some(SCFrameStatus(9)), false, 1)] {
            for _ in 0..times {
                sent.count(&sample(status, with_picture));
            }
        }
        assert_eq!(sent.to_string(), "3 complete (2 with a picture), 3 idle (0), 1 started (1), 1 unknown (0), 1 without a status (1)");
    }

    #[test]
    fn what_macos_says_becomes_what_the_user_is_told() {
        let says = |domain: &NSString, code: isize| why(Some(&NSError::new(code, domain)));
        let stream = unsafe { SCStreamErrorDomain };
        // The numbers are from SCError.h.
        assert_eq!([-3801, -3817, -3821, -3802].map(|code| says(stream, code)), [Why::Denied, Why::ByUser, Why::Failed, Why::Failed]);
        // No source: a closed window, or a display that sleeps. The recorder looks which it is.
        assert_eq!(says(stream, -3815), Why::Failed);
        assert_eq!((says(&NSString::from_str("NSCocoaErrorDomain"), -3801), why(None)), (Why::Failed, Why::Failed));
    }

    #[test]
    fn a_stream_has_the_size_and_the_colours_of_the_film_and_no_sound() {
        let size = Size { width: 1280, height: 830 };
        for is_screen in [false, true] {
            let it = configuration(size, is_screen);
            unsafe {
                assert_eq!((it.width(), it.height(), it.scalesToFit(), it.preservesAspectRatio()), (1280, 830, true, true));
                assert_eq!((it.capturesAudio(), it.captureMicrophone(), it.showsCursor()), (false, false, is_screen));
                assert_eq!((it.pixelFormat(), it.minimumFrameInterval().seconds()), (u32::from_be_bytes(*b"420v"), 0.1));
                assert_eq!((it.colorMatrix().to_string(), it.colorSpaceName().to_string()), ("ITU_R_709_2".into(), "kCGColorSpaceSRGB".into()));
            }
        }
    }

    /// Making them also compares each method with the protocol, as the frameworks know it.
    #[test]
    fn the_receivers_answer_to_what_macos_calls() {
        let (gives, given) = oneshot::channel();
        let observer = Observer::new(gives);
        observer.gives(Ok(None));
        observer.gives(Err(Why::Failed));
        assert!(given.blocking_recv().unwrap().is_ok_and(|filter| filter.is_none()), "only the first answer counts");
        for selector in [objc2::sel!(contentSharingPicker:didCancelForStream:), objc2::sel!(contentSharingPicker:didUpdateWithFilter:forStream:), objc2::sel!(contentSharingPickerStartDidFailWithError:)] {
            assert!(Observer::class().instance_method(selector).is_some());
        }

        let pictures = Arc::new(AtomicUsize::new(0));
        let count = pictures.clone();
        let seen = move |_: &CVPixelBuffer| {
            count.fetch_add(1, SeqCst);
        };
        let ends = Arc::new(Mutex::new(vec![]));
        let log = ends.clone();
        let sent = Arc::<Mutex<Sent>>::default();
        let receiver = Receiver::new(Outlet { picture: Box::new(seen), sent: sent.clone(), stopped: Arc::new(Box::new(move |why| log.lock().unwrap().push(why))), is_screen: false });
        // No stream is there, and none of these looks at it.
        let none: *const SCStream = std::ptr::null();
        unsafe {
            for status in [Is::Started, Is::Idle, Is::Complete] {
                let _: () = msg_send![&*receiver, stream: none, didOutputSampleBuffer: &*sample(Some(status), true), ofType: SCStreamOutputType::Screen];
            }
            let _: () = msg_send![&*receiver, stream: none, didStopWithError: &*NSError::new(-3817, SCStreamErrorDomain)];
            let _: () = msg_send![&*receiver, streamDidBecomeInactive: none];
        }
        assert_eq!(sent.lock().unwrap().to_string(), "1 complete (1 with a picture), 1 idle (1), 1 started (1)");
        assert_eq!((pictures.load(SeqCst), &ends.lock().unwrap()[..]), (2, &[Why::ByUser, Why::Closed][..]));
    }
}
