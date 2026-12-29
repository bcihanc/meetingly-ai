//! The file of a picture, with AVFoundation: here one part is written, picture by picture, and film/join.rs makes one film
//! of the parts and a sound. Nothing here knows of meetings, or of where the pictures come from.
//!
//! **The time in a part is the clock of the meeting**, which counts the sound that was heard (session.rs). Each picture is
//! placed where that clock is when it comes. So picture and sound cannot drift apart, also when the devices stutter and the
//! clock runs ahead of the time of day, and nothing has to be stretched afterwards.
//!
//! A window that stands still sends no pictures. Then the last one is written once more every second, which costs next to
//! nothing, so a part is always as long as the time that has passed. The file is written in pieces of two seconds, and
//! after a kill it can be read up to the last one.
//!
//! What comes long after the beginning of its part has black before it. So one part begins where the one before has ended,
//! and the film has no gaps: a gap would be an entry in the file's edit list, and players that are not Apple's skip those,
//! so that everything after it would come too early. A part that broke ends where it can be read, and so the next one begins
//! there too. Only a power cut that damages a part in the middle of a meeting can make a gap.

pub mod join;

use crate::objc::careful;
use crate::screen_recorder::{Clock, Size};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::Message;
use objc2_av_foundation::*;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::CMTime;
use objc2_core_video::*;
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString, NSURL};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;

/// Measured with a slide and four moving faces, 1920x1200: more shows no better letters. It is an average that the encoder
/// keeps to, and a window in which little moves takes far less.
const BITS_A_SECOND: i32 = 1_500_000;
const PICTURES_A_SECOND: i32 = 10;
/// How far a player has to go back at most for a jump, in seconds.
const KEY_PICTURE: i32 = 10;
/// A kill loses this much and no more.
const PIECE_MS: i64 = 2000;
/// When nothing new has come for so long, the last picture is written again.
const STILL_MS: u64 = 1000;
/// The first picture may be shown so much too early, before that is black.
pub const EARLY_MS: u64 = 2000;
/// What comes sooner after another one is left out. The clock goes on in steps, so pictures can seem closer than they are.
const CLOSEST_MS: u64 = 50;
/// How long the last picture of a part is.
const LAST_MS: u64 = 50;
/// Finishing takes some ms. Whatever takes this long hangs.
const FINISH_LIMIT: Duration = Duration::from_secs(20);

pub fn ms(time: u64) -> CMTime {
    // Safety: it only makes a value.
    unsafe { CMTime::new(time as i64, 1000) }
}

pub fn url(file: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()))
}

/// For the log. The words of an error can name the file.
pub fn told(error: Option<&NSError>) -> String {
    let one = |e: &NSError| format!("{} {}", e.domain(), e.code());
    let Some(error) = error else { return "no reason given".into() };
    let below = error.underlyingErrors();
    below.iter().fold(one(error), |line, e| format!("{line}, {}", one(&e)))
}

/// Constants that Apple's headers call optional, because old systems did not have them.
fn known<T: ?Sized>(constant: Option<&'static T>) -> &'static T {
    constant.expect("a constant of AVFoundation")
}

/// What may go to another thread: only one at a time uses it, under a lock.
struct Reel {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    /// The newest picture that has come, also when there was no room for it.
    newest: Option<CFRetained<CVPixelBuffer>>,
    /// Where the last one was written.
    at: Option<u64>,
    /// The clock at the last look. The film ends there when its meeting is over already.
    seen: u64,
    /// Nothing more is written: the part has ended, or the disk took nothing any more.
    over: bool,
    /// One that has come was written.
    has_picture: Arc<AtomicBool>,
}

// Safety: AVFoundation allows these on any thread, one at a time, and pictures are only read.
unsafe impl Send for Reel {}

struct Desk {
    reel: Mutex<Reel>,
    clock: Clock,
    /// Called when nothing more can be written.
    broken: Box<dyn Fn() + Send + Sync>,
}

/// One part, while it is written. Dropped without `end`, nothing of it stays.
pub struct Film {
    desk: Arc<Desk>,
    file: PathBuf,
    has_picture: Arc<AtomicBool>,
}

impl Film {
    /// The file is there from now on, and has its pictures once the first comes. `broken` is called when the disk does not
    /// take any more, or the encoder fails.
    pub fn begin(file: &Path, size: Size, clock: Clock, broken: impl Fn() + Send + Sync + 'static) -> Result<Film, String> {
        let reel = careful("film", "opening a file", || open(file, size)).unwrap_or_else(|| Err("exception".into()))?;
        // It makes a file with the usual rights. Nobody else could open the folder meanwhile.
        std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.kind().to_string())?;
        let has_picture = reel.has_picture.clone();
        let desk = Arc::new(Desk { reel: Mutex::new(reel), clock, broken: Box::new(broken) });
        let still = Arc::downgrade(&desk);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(STILL_MS / 5));
            match still.upgrade() {
                Some(desk) if desk.still() => {}
                _ => return,
            }
        });
        Ok(Film { desk, file: file.into(), has_picture })
    }

    /// Whether there is one to see by now. Asked without a lock: whoever writes can be waiting for the encoder.
    pub fn has_picture(&self) -> bool {
        self.has_picture.load(SeqCst)
    }

    /// Whoever brings pictures. It can outlive the film, and then does nothing.
    pub fn projector(&self) -> impl Fn(&CVPixelBuffer) + Send + Sync + 'static {
        let desk = Arc::downgrade(&self.desk);
        move |picture| {
            if let Some(desk) = desk.upgrade() {
                desk.picture(picture);
            }
        }
    }

    /// Closes the file at the present time of the clock, and says how long it is, in ms. With `black` the film ends in black:
    /// no picture follows, and players go on showing the last one. When the disk or the encoder has failed, it is as long
    /// as what can be read. None when there is no picture in it: then there is no file.
    pub async fn end(self, black: bool) -> Option<u64> {
        match self.close(black).await {
            Ok(length) => length,
            Err(e) => {
                crate::warn!("film", "a part of a picture could not be closed: {e}");
                join::rest(self.file.clone()).await
            }
        }
    }

    async fn close(&self, black: bool) -> Result<Option<u64>, String> {
        let desk = self.desk.clone();
        let was_broken = std::mem::replace(&mut desk.lock().over, true);
        if was_broken {
            return Err("it was broken".into());
        }
        let (at, now) = {
            let mut reel = desk.lock();
            reel.seen = (desk.clock)().unwrap_or(reel.seen);
            (reel.at, reel.seen)
        };
        let Some(at) = at else {
            careful("film", "leaving a file", || unsafe { desk.lock().writer.cancelWriting() });
            return Ok(None);
        };
        // The writer makes the last picture as long as the time between it and the one before. So there are two at the end,
        // close to each other, also when that makes the film a moment longer.
        let end = now.max(at + 3 * LAST_MS);
        desk.write_when_ready(end - 2 * LAST_MS, false).await?;
        desk.write_when_ready(end - LAST_MS, black).await?;
        let (done, is_done) = oneshot::channel();
        let done = Mutex::new(Some(done));
        careful("film", "closing a file", || {
            let reel = desk.lock();
            let finished = RcBlock::new(move || {
                if let Some(done) = done.lock().unwrap().take() {
                    let _ = done.send(());
                }
            });
            // Safety: all pictures are written, and the writer makes a copy of the block.
            unsafe {
                reel.input.markAsFinished();
                reel.writer.finishWritingWithCompletionHandler(&finished);
            }
        });
        tokio::time::timeout(FINISH_LIMIT, is_done).await.map_err(|_| "it does not finish")?.map_err(|_| "it could not be closed")?;
        desk.lock().complete()?;
        Ok(Some(end))
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        let mut reel = self.desk.lock();
        if !std::mem::replace(&mut reel.over, true) {
            careful("film", "leaving a file", || unsafe { reel.writer.cancelWriting() });
        }
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, Reel> {
        self.reel.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn picture(&self, picture: &CVPixelBuffer) {
        let Some(now) = (self.clock)() else { return };
        let mut reel = self.lock();
        if reel.over {
            return;
        }
        reel.seen = now;
        // Safety: it is a picture that lives.
        reel.newest = Some(unsafe { CFRetained::retain(NonNull::from(picture)) });
        if reel.at.is_none_or(|at| now >= at + CLOSEST_MS) {
            self.show_newest(reel, now);
        }
    }

    /// The last picture once more, when it is time, or one for which there was no room when it came. False when the film is
    /// over.
    fn still(&self) -> bool {
        // Without a clock the end is near.
        let Some(now) = (self.clock)() else { return true };
        let mut reel = self.lock();
        if reel.over {
            return false;
        }
        reel.seen = now;
        if reel.at.is_some_and(|at| now < at + STILL_MS) {
            return true;
        }
        self.show_newest(reel, now)
    }

    /// False when nothing can be written any more.
    fn show_newest(&self, mut reel: MutexGuard<'_, Reel>, now: u64) -> bool {
        let Err(e) = reel.show_newest(now) else { return true };
        // Before anybody else can try: the stream and `still` have different threads, and only the first may tell it.
        reel.over = true;
        drop(reel);
        crate::warn!("film", "a part of a picture ends: {e}");
        (self.broken)();
        false
    }

    async fn write_when_ready(&self, place: u64, black: bool) -> Result<(), String> {
        for _ in 0..200 {
            let written = {
                let mut reel = self.lock();
                if black { reel.write_black(place) } else { reel.write_newest(place) }
            };
            if written? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err("the encoder does not go on".into())
    }
}

impl Reel {
    /// The newest picture, if one has ever come. Before the first one it is black, unless that comes early enough.
    fn show_newest(&mut self, now: u64) -> Result<bool, String> {
        if self.at.is_none() && self.newest.is_some() {
            if now <= EARLY_MS {
                return self.write_newest(0);
            }
            // Without the black before it the part would begin with a gap.
            if !self.write_black(0)? {
                return Ok(false);
            }
        }
        self.write_newest(now)
    }

    fn write_newest(&mut self, place: u64) -> Result<bool, String> {
        match self.newest.clone() {
            Some(picture) => {
                let written = self.write(&picture, place)?;
                self.has_picture.fetch_or(written, SeqCst);
                Ok(written)
            }
            None => Ok(false),
        }
    }

    fn write_black(&mut self, place: u64) -> Result<bool, String> {
        let black = self.black()?;
        self.write(&black, place)
    }

    /// False when the encoder has no room for it now. In a call nobody waits for that.
    fn write(&mut self, picture: &CVPixelBuffer, place: u64) -> Result<bool, String> {
        // Safety: the picture is not changed any more, and the places only grow.
        let written = careful("film", "writing a picture", || unsafe {
            if !self.input.isReadyForMoreMediaData() {
                return self.is_writing().then_some(false);
            }
            self.adaptor.appendPixelBuffer_withPresentationTime(picture, ms(place)).then_some(true)
        });
        match written.flatten() {
            Some(written) => {
                self.at = if written { Some(place) } else { self.at };
                Ok(written)
            }
            None => Err(told(unsafe { self.writer.error() }.as_deref())),
        }
    }

    fn is_writing(&self) -> bool {
        // Safety: it only looks.
        unsafe { self.writer.status() == AVAssetWriterStatus::Writing }
    }

    fn complete(&self) -> Result<(), String> {
        // Safety: these only look.
        unsafe { if self.writer.status() == AVAssetWriterStatus::Completed { Ok(()) } else { Err(told(self.writer.error().as_deref())) } }
    }

    fn black(&self) -> Result<CFRetained<CVPixelBuffer>, String> {
        let mut made: *mut CVPixelBuffer = std::ptr::null_mut();
        // Safety: the pool belongs to a writer that has started, and hands the picture over to us.
        let picture = unsafe {
            let pool = self.adaptor.pixelBufferPool().ok_or("no pictures to fill")?;
            CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut made));
            NonNull::new(made).map(|made| CFRetained::from_raw(made)).ok_or("no picture to fill")?
        };
        fill(&picture, 16);
        Ok(picture)
    }
}

/// Makes the whole picture one shade of grey, 16 for black to 235 for white.
fn fill(picture: &CVPixelBuffer, shade: u8) {
    // Safety: while it is locked, each plane has as many bytes as it says.
    unsafe {
        CVPixelBufferLockBaseAddress(picture, CVPixelBufferLockFlags(0));
        for (plane, value) in [(0, shade), (1, 128)] {
            let bytes = CVPixelBufferGetBytesPerRowOfPlane(picture, plane) * CVPixelBufferGetHeightOfPlane(picture, plane);
            std::ptr::write_bytes(CVPixelBufferGetBaseAddressOfPlane(picture, plane).cast::<u8>(), value, bytes);
        }
        CVPixelBufferUnlockBaseAddress(picture, CVPixelBufferLockFlags(0));
    }
}

fn open(file: &Path, size: Size) -> Result<Reel, String> {
    let settings = encoder(size);
    // Safety: the settings have the types that their keys want, and everything is set before the writer starts.
    unsafe {
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url(file), known(AVFileTypeMPEG4)).map_err(|e| told(Some(&e)))?;
        writer.setMovieFragmentInterval(CMTime::new(PIECE_MS, 1000));
        writer.setMovieTimeScale(1000);
        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(known(AVMediaTypeVideo), Some(&settings));
        input.setExpectsMediaDataInRealTime(true);
        input.setMediaTimeScale(1000);
        let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&input, Some(&pictures(size)));
        writer.addInput(&input);
        if !writer.startWriting() {
            return Err(told(writer.error().as_deref()));
        }
        writer.startSessionAtSourceTime(ms(0));
        Ok(Reel { writer, input, adaptor, newest: None, at: None, seen: 0, over: false, has_picture: Default::default() })
    }
}

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

fn number(value: i32) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_i32(value))))
}

/// Not the number 0: the encoder leaves that out without a word.
fn no() -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_bool(false))))
}

fn word(value: &'static NSString) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(value.retain()))
}

fn settings(entries: &[(&NSString, Retained<AnyObject>)]) -> Settings {
    let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) = entries.iter().map(|(key, value)| (*key, &**value)).unzip();
    NSDictionary::from_slices(&keys, &values)
}

/// HEVC as WebKit and QuickTime play it (hvc1). No picture refers to a later one, so their times are simply in order.
fn encoder(size: Size) -> Settings {
    // Safety: they are constants.
    unsafe {
        let colours = settings(&[
            (known(AVVideoColorPrimariesKey), word(known(AVVideoColorPrimaries_ITU_R_709_2))),
            (known(AVVideoTransferFunctionKey), word(known(AVVideoTransferFunction_ITU_R_709_2))),
            (known(AVVideoYCbCrMatrixKey), word(known(AVVideoYCbCrMatrix_ITU_R_709_2))),
        ]);
        let quality = settings(&[
            (known(AVVideoAverageBitRateKey), number(BITS_A_SECOND)),
            (known(AVVideoExpectedSourceFrameRateKey), number(PICTURES_A_SECOND)),
            (known(AVVideoMaxKeyFrameIntervalDurationKey), number(KEY_PICTURE)),
            (known(AVVideoAllowFrameReorderingKey), no()),
        ]);
        settings(&[
            (known(AVVideoCodecKey), word(known(AVVideoCodecTypeHEVC))),
            (known(AVVideoWidthKey), number(size.width as i32)),
            (known(AVVideoHeightKey), number(size.height as i32)),
            // A picture of another shape is fitted in.
            (known(AVVideoScalingModeKey), word(known(AVVideoScalingModeResizeAspect))),
            (known(AVVideoColorPropertiesKey), Retained::into_super(Retained::into_super(colours))),
            (known(AVVideoCompressionPropertiesKey), Retained::into_super(Retained::into_super(quality))),
        ])
    }
}

/// What the pictures are made of: brightness in one plane and colour in another, as the screen's stream hands them out and
/// the encoder takes them.
pub const PIXELS: u32 = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;

fn pictures(size: Size) -> Settings {
    // Safety: a CFString is an NSString.
    let key = |key: &'static CFString| unsafe { &*(key as *const CFString).cast::<NSString>() };
    // Safety: they are constants.
    unsafe {
        settings(&[
            (key(kCVPixelBufferPixelFormatTypeKey), number(PIXELS as i32)),
            (key(kCVPixelBufferWidthKey), number(size.width as i32)),
            (key(kCVPixelBufferHeightKey), number(size.height as i32)),
        ])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::session::tests::until;
    use crate::test_dir::test_dir;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::time::Instant;

    pub const SMALL: Size = Size { width: 320, height: 240 };

    /// A picture of one shade, 16 for black to 235 for white.
    pub fn grey(size: Size, shade: u8) -> CFRetained<CVPixelBuffer> {
        let mut made: *mut CVPixelBuffer = std::ptr::null_mut();
        let picture = unsafe {
            CVPixelBufferCreate(None, size.width as usize, size.height as usize, PIXELS, None, NonNull::from(&mut made));
            CFRetained::from_raw(NonNull::new(made).unwrap())
        };
        fill(&picture, shade);
        picture
    }

    /// A clock that goes on when the test says so.
    #[derive(Clone, Default)]
    pub struct Hand(Arc<(AtomicU64, AtomicBool)>);

    impl Hand {
        pub fn set(&self, ms: u64) {
            self.0 .0.store(ms, SeqCst);
        }
        fn stop(&self) {
            self.0 .1.store(true, SeqCst);
        }
        pub fn clock(&self) -> Clock {
            let hand = self.0.clone();
            Arc::new(move || (!hand.1.load(SeqCst)).then(|| hand.0.load(SeqCst)))
        }
    }

    /// Where each picture of a film begins, in ms, and how bright its middle and its left edge are. As a player gets them.
    fn read(file: &Path) -> Vec<(u64, u8, u8)> {
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url(file), None);
            #[allow(deprecated)]
            let track = asset.tracksWithMediaType(known(AVMediaTypeVideo)).firstObject().expect("no picture");
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, Some(&pictures_only()));
            reader.addOutput(&output);
            assert!(reader.startReading());
            let mut found = vec![];
            while let Some(sample) = output.copyNextSampleBuffer() {
                let Some(picture) = sample.image_buffer() else { continue };
                CVPixelBufferLockBaseAddress(&picture, CVPixelBufferLockFlags::ReadOnly);
                let bytes = CVPixelBufferGetBytesPerRowOfPlane(&picture, 0);
                let row = CVPixelBufferGetHeight(&picture) / 2;
                let at = |x: usize| *CVPixelBufferGetBaseAddressOfPlane(&picture, 0).cast::<u8>().add(row * bytes + x);
                found.push(((sample.presentation_time_stamp().seconds() * 1000.0).round() as u64, at(CVPixelBufferGetWidth(&picture) / 2), at(4)));
                CVPixelBufferUnlockBaseAddress(&picture, CVPixelBufferLockFlags::ReadOnly);
            }
            found
        }
    }

    fn pictures_only() -> Settings {
        let key = unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const CFString).cast::<NSString>() };
        settings(&[(key, number(PIXELS as i32))])
    }

    /// The length of the film in ms, and the shades that it shows at these times. HEVC keeps a flat grey to a shade or two.
    pub fn shown(file: &Path, times: &[u64]) -> (u64, Vec<u8>) {
        let pictures = read(file);
        let shade = |time: &u64| pictures.iter().rev().find(|(at, ..)| at <= time).map_or(0, |(_, shade, _)| (shade + 2) / 5 * 5);
        (join::length(file), times.iter().map(shade).collect())
    }

    /// A picture comes at this moment, and again as long as the encoder has no room for it.
    async fn comes(film: &Film, hand: &Hand, now: u64, picture: CFRetained<CVPixelBuffer>) {
        {
            // In one step. Otherwise the picture before it could be repeated at this moment, and this one is left out.
            let mut reel = film.desk.lock();
            hand.set(now);
            reel.newest = Some(picture.clone());
        }
        until("room for a picture", || {
            film.desk.picture(&picture);
            film.desk.lock().at.is_some_and(|at| now < at + CLOSEST_MS)
        })
        .await;
    }

    /// A part whose pictures come at these moments, each with its shade, and which ends at `end`.
    pub async fn part(file: &Path, pictures: &[(u64, u8)], end: u64, black: bool) {
        let hand = Hand::default();
        let film = Film::begin(file, SMALL, hand.clock(), || panic!("broken")).unwrap();
        for (at, shade) in pictures {
            comes(&film, &hand, *at, grey(SMALL, *shade)).await;
        }
        hand.set(end);
        assert_eq!(film.end(black).await, Some(end));
    }

    fn file_in(name: &str) -> PathBuf {
        let dir = test_dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("part.mp4")
    }

    #[tokio::test]
    async fn each_picture_is_shown_from_the_moment_when_it_came() {
        let file = file_in("film");
        part(&file, &[(40, 50), (1000, 100), (1100, 150), (4500, 200)], 6000, false).await;
        assert_eq!(shown(&file, &[0, 900, 1050, 1200, 4400, 4600, 5999]), (6000, vec![50, 50, 100, 150, 150, 200, 200]));
        // Nobody else on this computer can open it.
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(&file).unwrap()) & 0o777, 0o600);
    }

    #[tokio::test]
    async fn a_window_that_stands_still_makes_a_part_as_long_as_the_time() {
        let file = file_in("film-still");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        film.projector()(&grey(SMALL, 100));
        for second in 1..=5 {
            hand.set(second * 1000);
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let so_far = film.desk.lock().at.unwrap();
        assert_eq!(so_far, 5000, "a kill now would not lose five seconds of a still picture");
        // Then something moves. Also when the encoder has no room for it now, it is what the film ends with.
        hand.set(5500);
        film.projector()(&grey(SMALL, 150));
        hand.set(63_000);
        assert_eq!(film.end(false).await, Some(63_000));
        assert_eq!(shown(&file, &[0, 5400, 62_999]), (63_000, vec![100, 100, 150]));
        assert!(read(&file).len() < 10);
    }

    #[tokio::test]
    async fn the_time_is_the_clock_of_the_meeting_and_not_the_time_of_day() {
        let file = file_in("film-clock");
        // The clock runs ahead, stands for a moment, and goes on.
        part(&file, &[(0, 50), (10_000, 100), (10_010, 150), (10_020, 150), (10_300, 200)], 20_000, false).await;
        assert_eq!(shown(&file, &[9_999, 10_000, 10_299, 10_300]), (20_000, vec![50, 100, 100, 200]));
    }

    #[tokio::test]
    async fn before_a_picture_that_comes_late_it_is_black() {
        let file = file_in("film-late");
        part(&file, &[(600_000, 100), (601_000, 150)], 602_000, true).await;
        assert_eq!(shown(&file, &[0, 599_999, 600_000, 601_500, 601_999]), (602_000, vec![15, 15, 100, 150, 15]), "and at its end, as it was asked for");
        // A moment is no gap, only a window that takes its time.
        let file = file_in("film-early");
        part(&file, &[(EARLY_MS, 100)], 3000, false).await;
        assert_eq!(shown(&file, &[0, 2999]), (3000, vec![100; 2]));
    }

    #[tokio::test]
    async fn a_window_of_another_shape_is_fitted_in() {
        let file = file_in("film-shape");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        for (at, size) in [(0, SMALL), (1000, Size { width: 200, height: 600 }), (2000, Size { width: 1280, height: 960 })] {
            comes(&film, &hand, at, grey(size, 200)).await;
        }
        hand.set(3000);
        assert_eq!(film.end(false).await, Some(3000));
        let edge = |time| read(&file).into_iter().rev().find(|(at, ..)| *at <= time).map(|(_, middle, edge)| (middle > 190, edge > 190));
        assert_eq!([edge(500), edge(1500), edge(2500)], [Some((true, true)), Some((true, false)), Some((true, true))]);
    }

    #[tokio::test]
    async fn without_a_picture_there_is_no_file() {
        let file = file_in("film-none");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        assert!(file.exists());
        hand.set(5000);
        assert_eq!(film.end(true).await, None);
        assert!(!file.exists());
        // Nor when it is given up.
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        let show = film.projector();
        show(&grey(SMALL, 100));
        drop(film);
        assert!(!file.exists());
        show(&grey(SMALL, 100));
    }

    #[tokio::test]
    async fn a_film_whose_meeting_is_over_ends_where_the_clock_was_last_seen() {
        let file = file_in("film-over");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        comes(&film, &hand, 0, grey(SMALL, 100)).await;
        comes(&film, &hand, 2500, grey(SMALL, 150)).await;
        hand.stop();
        film.projector()(&grey(SMALL, 200));
        assert_eq!(film.end(false).await, Some(2650));
        assert_eq!(shown(&file, &[1000, 2500, 2649]), (2650, vec![100, 150, 150]));
    }

    /// The writer gives up over a picture from the past, as over a full disk. The last one was at `now`.
    async fn break_it(film: &Film, now: u64) {
        for place in [now + 50, now - 500] {
            until("room for a picture", || film.desk.lock().write(&grey(SMALL, 100), place) != Ok(false)).await;
        }
        // It gives up only when it comes to that one. Until then the clock stands, so nothing more gets into the file.
        until("the writer to give up", || !film.desk.lock().is_writing()).await;
    }

    #[tokio::test]
    async fn when_nothing_can_be_written_any_more_that_is_told_once() {
        let file = file_in("film-broken");
        let (hand, told) = (Hand::default(), Arc::new(AtomicUsize::new(0)));
        let tell = told.clone();
        let film = Film::begin(&file, SMALL, hand.clock(), move || { tell.fetch_add(1, SeqCst); }).unwrap();
        hand.set(1000);
        film.projector()(&grey(SMALL, 100));
        break_it(&film, 1000).await;
        hand.set(3000);
        // New pictures and the last one once more come on different threads, also at the same moment.
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|threads| {
            for n in 0..8 {
                let (film, start) = (&film, &start);
                threads.spawn(move || {
                    let picture = grey(SMALL, 100);
                    start.wait();
                    if n % 2 == 0 { film.desk.picture(&picture) } else { assert!(!film.desk.still()) }
                });
            }
        });
        // Whoever was first can still be on the way to tell it.
        until("the word that it is broken", || told.load(SeqCst) > 0).await;
        // Nothing of it was on the disk yet.
        assert_eq!(film.end(false).await, None);
        assert_eq!(told.load(SeqCst), 1);
        assert!(!file.exists());
    }

    /// The next part begins where this one ends, so it must say how far it can be read.
    #[tokio::test]
    async fn a_part_that_broke_is_as_long_as_what_is_on_the_disk() {
        let file = file_in("film-rest");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        let show = film.projector();
        for n in 0..70 {
            hand.set(n * 100);
            show(&grey(SMALL, 50 + n as u8));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        break_it(&film, 6900).await;
        for n in 0..50 {
            hand.set(7000 + n * 100);
            show(&grey(SMALL, 100));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let length = film.end(false).await.unwrap();
        assert_eq!(length, join::length(&file));
        assert!((2000..=7000).contains(&length), "{length}");
    }

    #[tokio::test]
    async fn a_picture_for_which_there_was_no_room_is_written_as_soon_as_there_is() {
        let file = file_in("film-busy");
        let hand = Hand::default();
        let film = Film::begin(&file, SMALL, hand.clock(), || {}).unwrap();
        assert!(!film.has_picture());
        // The encoder was busy when the only picture of a window that stands still came, long after the beginning.
        hand.set(5000);
        film.desk.lock().newest = Some(grey(SMALL, 100));
        until("the picture", || film.has_picture()).await;
        hand.set(8000);
        assert_eq!(film.end(false).await, Some(8000));
        assert_eq!(shown(&file, &[0, 4900, 5000, 7999]), (8000, vec![15, 15, 100, 100]));
    }

    const KILLED: &str = "MEETINGLY_TEST_KILLED_FILM";

    /// Not a test of its own: what the next one starts as another process, and kills.
    #[test]
    #[ignore = "is killed"]
    fn a_film_that_is_killed() {
        let Ok(file) = std::env::var(KILLED) else { return };
        // It stands until the encoder is there, which takes seconds on a busy computer.
        let start = Arc::new(std::sync::OnceLock::<Instant>::new());
        let started = start.clone();
        let clock: Clock = Arc::new(move || Some(started.get().map_or(0, |began| began.elapsed().as_millis() as u64)));
        let film = Film::begin(Path::new(&file), SMALL, clock, || {}).unwrap();
        let show = film.projector();
        let began = *start.get_or_init(Instant::now);
        for n in 0.. {
            // It stands still in the middle.
            if !(20..40).contains(&n) {
                show(&grey(SMALL, 50 + (n % 30) as u8 * 5));
            }
            println!("at {}", began.elapsed().as_millis());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn a_kill_loses_the_last_seconds_and_nothing_before_them() {
        use std::io::BufRead;
        let file = file_in("film-kill");
        let me = "film::tests::a_film_that_is_killed";
        let mut run = std::process::Command::new(std::env::current_exe().unwrap());
        let mut run = run.args(["--exact", me, "--ignored", "--nocapture"]).env(KILLED, &file).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut lines = std::io::BufReader::new(run.stdout.take().unwrap()).lines().map_while(Result::ok);
        let at = lines.find_map(|line| line.rsplit_once("at ")?.1.parse().ok().filter(|at: &u64| *at >= 7300)).expect("it ended by itself");
        run.kill().unwrap(); // SIGKILL
        run.wait().unwrap();
        let (length, shades) = shown(&file, &[0]);
        assert_eq!(shades, [50]);
        // A piece of two seconds, and a moment until it is on the disk.
        assert!(length + 3000 >= at && length <= at + 200, "{length} of {at} ms");
    }
}
