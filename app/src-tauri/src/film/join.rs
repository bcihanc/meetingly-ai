//! One film of the parts of a picture and a sound. Nothing is encoded again, so an hour (680 MB) takes 5 seconds. Meanwhile
//! the film is on the disk twice.

use super::{known, ms, told, url};
use crate::objc::careful;
use crate::sound_file::convert;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_av_foundation::*;
use objc2_core_media::kCMPersistentTrackID_Invalid;
use objc2_foundation::{NSDictionary, NSNumber};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;

/// 18 hours take two minutes at most, so whatever takes this long hangs.
const LIMIT: Duration = Duration::from_secs(15 * 60);
/// How far a track of the film may be from what it was made of, in ms.
const TOLERANCE_MS: u64 = 250;

/// Makes `out` of these parts, each with its place in ms, in order, and of the sound, which begins at 0. A part that is
/// damaged is left out. It is an error when none can be read, or when a track is not as long as expected. An error is for
/// the log, and leaves no file. Neither is there one when there is nothing to see in any part, and that is no error.
pub async fn join(parts: Vec<(u64, PathBuf)>, sound: Option<PathBuf>, out: PathBuf) -> Result<bool, String> {
    let explicit = out.with_extension("sound.mp4");
    let _ = (fs::remove_file(&out), fs::remove_file(&explicit)); // of a run that was killed
    let joined = join_with(parts, sound, &explicit, &out).await;
    let _ = fs::remove_file(&explicit);
    joined.inspect_err(|_| drop(fs::remove_file(&out)))
}

async fn join_with(parts: Vec<(u64, PathBuf)>, sound: Option<PathBuf>, explicit: &Path, out: &Path) -> Result<bool, String> {
    let with_pictures = move || parts.into_iter().map(|part| Ok((has_pictures(&part.1)?, part))).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.kind().to_string());
    let parts: Vec<_> = blocking(with_pictures).await?.into_iter().filter(|(has_pictures, _)| *has_pictures).map(|(_, part)| part).collect();
    if parts.is_empty() {
        return Ok(false);
    }
    if let Some(sound) = &sound {
        // AAC begins with some samples that nobody should hear. An m4a says how many in a note of Apple's own, and the film
        // would lose it: its sound would come 0.13 s late in other players. In this copy the edit list says it. The packets
        // stay the same.
        convert(&["-f", "mp4f", "-d", "0"], sound, explicit).await?;
    }
    let (sound, file) = (sound.map(|_| explicit.to_path_buf()), out.to_path_buf());
    let (expected, export) = blocking(move || compose(&parts, sound.as_deref(), &file)).await?;
    export.run().await?;
    fs::set_permissions(out, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.kind().to_string())?;
    let file = out.to_path_buf();
    let got = blocking(move || Ok(Lengths::of(&asset(&file)))).await?;
    if got.is_like(&expected) { Ok(true) } else { Err(format!("{expected:?} became {got:?}")) }
}

/// Reading a file waits for the disk. An exception of Objective-C is an error here.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let work = move || careful("film", "joining", work).unwrap_or_else(|| Err("exception".into()));
    tokio::task::spawn_blocking(work).await.map_err(|_| "it panicked")?
}

/// How long the tracks are, in ms. 0 without one.
#[derive(Debug)]
struct Lengths {
    picture: u64,
    sound: u64,
}

impl Lengths {
    fn of(asset: &AVAsset) -> Lengths {
        let length = |kind| track(asset, kind).map_or(0, |track| {
            // Safety: these only look.
            let range = unsafe { track.timeRange() };
            to_ms(unsafe { range.start.seconds() + range.duration.seconds() })
        });
        // Safety: they are constants.
        unsafe { Lengths { picture: length(known(AVMediaTypeVideo)), sound: length(known(AVMediaTypeAudio)) } }
    }

    fn is_like(&self, expected: &Lengths) -> bool {
        self.picture.abs_diff(expected.picture) <= TOLERANCE_MS && self.sound.abs_diff(expected.sound) <= TOLERANCE_MS
    }
}

fn to_ms(seconds: f64) -> u64 {
    (seconds * 1000.0).round() as u64
}

fn asset(file: &Path) -> Retained<AVURLAsset> {
    // Safety: the option is a number, as its key wants it.
    unsafe {
        let exactly = NSDictionary::from_slices(&[AVURLAssetPreferPreciseDurationAndTimingKey], &[NSNumber::new_bool(true).as_ref()]);
        AVURLAsset::URLAssetWithURL_options(&url(file), Some(&exactly))
    }
}

#[allow(deprecated)] // the new way calls back, and here somebody waits anyway
fn track(asset: &AVAsset, kind: &AVMediaType) -> Option<Retained<AVAssetTrack>> {
    // Safety: it only looks, and waits for the disk.
    unsafe { asset.tracksWithMediaType(kind) }.firstObject()
}

/// The first two seconds of a part have no table of their pictures yet. After a kill in them there is nothing to show.
fn has_pictures(file: &Path) -> std::io::Result<bool> {
    let mut file = File::open(file)?;
    let (end, mut at) = (file.metadata()?.len(), 0);
    while at + 8 <= end {
        let mut head = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head[..8])?;
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            1 => {
                file.read_exact(&mut head[8..])?;
                u64::from_be_bytes(head[8..].try_into().unwrap_or_default())
            }
            size => size.into(),
        };
        if &head[4..8] == b"moov" {
            return Ok(true);
        }
        if size < 8 {
            break; // the rest of the file
        }
        at = at.saturating_add(size);
    }
    Ok(false)
}

/// How much can be read of a part that was not closed, in ms. A file in which there is nothing goes.
pub async fn rest(file: PathBuf) -> Option<u64> {
    let length = move || match has_pictures(&file) {
        Ok(true) => Ok(Lengths::of(&asset(&file)).picture),
        Ok(false) => fs::remove_file(&file).map(|_| 0).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    blocking(length).await.ok().filter(|length| *length > 0)
}

fn compose(parts: &[(u64, PathBuf)], sound: Option<&Path>, out: &Path) -> Result<(Lengths, Export), String> {
    let mut expected = Lengths { picture: 0, sound: 0 };
    // Safety: all of this belongs to this thread, until the export goes on by itself. The files stay until it is done.
    unsafe {
        let film = AVMutableComposition::composition();
        let new_track = |kind| film.addMutableTrackWithMediaType_preferredTrackID(kind, kCMPersistentTrackID_Invalid).ok_or("no track");
        let picture = new_track(known(AVMediaTypeVideo))?;
        let mut damaged = 0;
        for (place, file) in parts {
            let part = asset(file);
            let track = track(&part, known(AVMediaTypeVideo)).filter(|track| to_ms(track.timeRange().duration.seconds()) > 0);
            // Never into the part before.
            let place = expected.picture.max(*place);
            let is_in = |track: &AVAssetTrack| picture.insertTimeRange_ofTrack_atTime_error(track.timeRange(), track, ms(place)).is_ok();
            match track.filter(|track| is_in(track)) {
                Some(track) => expected.picture = place + to_ms(track.timeRange().duration.seconds()),
                None => damaged += 1,
            }
        }
        if damaged > 0 {
            crate::warn!("film", "{damaged} of {} parts of a picture cannot be read", parts.len());
        }
        if expected.picture == 0 {
            return Err("no part can be read".into());
        }
        if let Some(sound) = sound {
            let sound = asset(sound);
            let track = track(&sound, known(AVMediaTypeAudio)).ok_or("the sound cannot be read")?;
            new_track(known(AVMediaTypeAudio))?.insertTimeRange_ofTrack_atTime_error(track.timeRange(), &track, ms(0)).map_err(|e| told(Some(&e)))?;
            expected.sound = to_ms(track.timeRange().duration.seconds());
        }
        let export = AVAssetExportSession::exportSessionWithAsset_presetName(&film, AVAssetExportPresetPassthrough).ok_or("it cannot be exported")?;
        export.setOutputFileType(Some(known(AVFileTypeMPEG4)));
        export.setOutputURL(Some(&url(out)));
        // Its table is at the beginning, so a player that reads it over a network can begin at once.
        export.setShouldOptimizeForNetworkUse(true);
        Ok((expected, Export(export)))
    }
}

struct Export(Retained<AVAssetExportSession>);

// Safety: Apple calls its handler on any thread, and so it is used on any thread, one at a time.
unsafe impl Send for Export {}
unsafe impl Sync for Export {}

impl Export {
    async fn run(self) -> Result<(), String> {
        let (done, is_done) = oneshot::channel();
        let done = Mutex::new(Some(done));
        careful("film", "joining", || {
            let handler = RcBlock::new(move || {
                if let Some(done) = done.lock().unwrap().take() {
                    let _ = done.send(());
                }
            });
            // Safety: the export makes a copy of the block.
            unsafe { self.0.exportAsynchronouslyWithCompletionHandler(&handler) }
        });
        let ended = tokio::time::timeout(LIMIT, is_done).await;
        // Safety: these only look, or end what nobody waits for any more.
        #[allow(deprecated)]
        unsafe {
            if ended.is_err() {
                self.0.cancelExport();
                return Err("it does not end".into());
            }
            if self.0.status() == AVAssetExportSessionStatus::Completed { Ok(()) } else { Err(told(self.0.error().as_deref())) }
        }
    }
}

/// How long a film is, in ms.
#[cfg(test)]
pub fn length(file: &Path) -> u64 {
    let lengths = Lengths::of(&asset(file));
    lengths.picture.max(lengths.sound)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::film::tests::{grey, part, shown, Hand};
    use crate::film::{Clock, Film};
    use crate::screen_recorder::Size;
    use crate::sound_file::{half_packed, header, right_side, SAMPLES};
    use crate::test_dir::test_dir;
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A packed sound with a short tone at the beginning of each second, and nothing between them.
    pub async fn sound(file: &Path, seconds: u64) {
        let tone = |n: u64| if n % SAMPLES < 320 { ((n % 16) as f64 * std::f64::consts::PI / 8.0).sin() * 12_000.0 } else { 0.0 };
        let samples = (0..seconds * SAMPLES).flat_map(|n| [tone(n) as i16; 2]).flat_map(i16::to_le_bytes);
        let wav = file.with_extension("wav");
        fs::write(&wav, [header((seconds * SAMPLES * 4) as u32), samples.collect()].concat()).unwrap();
        half_packed(&wav, file, seconds as f64).await.unwrap();
        fs::remove_file(wav).unwrap();
    }

    /// Where the tones of a film begin, in ms.
    async fn tones(film: &Path) -> Vec<u64> {
        let wav = film.with_extension("heard.wav");
        convert(&["-f", "WAVE", "-d", "LEI16@16000"], film, &wav).await.unwrap();
        let side = right_side(&wav).unwrap();
        fs::remove_file(wav).unwrap();
        let mut found: Vec<usize> = vec![];
        for (n, _) in side.iter().enumerate().filter(|(_, sample)| sample.abs() > 0.1) {
            if found.last().is_none_or(|last| n - last > SAMPLES as usize / 2) {
                found.push(n);
            }
        }
        found.into_iter().map(|n| n as u64 / 16).collect()
    }

    /// The edit list of each track: its entries as length in the film, in ms, and first sample. Every player that reads one
    /// at all can follow a single entry.
    fn edits(film: &Path) -> Vec<Vec<(u32, i32)>> {
        let bytes = fs::read(film).unwrap();
        let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        let lists = (0..bytes.len() - 4).filter(|at| &bytes[*at..at + 4] == b"elst");
        lists.map(|at| (0..number(at + 8) as usize).map(|n| at + 12 + n * 12).map(|at| (number(at), number(at + 4) as i32)).collect()).collect()
    }

    fn folder(name: &str) -> PathBuf {
        let dir = test_dir(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn the_parts_and_the_sound_become_one_film_with_everything_in_its_place() {
        let dir = folder("join");
        let [a, b, wav, out] = ["a.mp4", "b.mp4", "sound.m4a", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50), (3000, 100)], 5000, false).await;
        // This one began long after the first had ended.
        part(&b, &[(4000, 150), (6000, 200)], 7000, true).await;
        sound(&wav, 15).await;
        join(vec![(0, a.clone()), (5000, b.clone())], Some(wav.clone()), out.clone()).await.unwrap();

        assert_eq!(shown(&out, &[0, 2999, 3000, 5500, 8999, 9000, 11_000, 11_999]), (15_000, vec![50, 50, 100, 15, 15, 150, 200, 15]));
        let heard = tones(&out).await;
        assert!(heard.len() == 15 && heard.iter().zip(0..).all(|(at, second)| at.abs_diff(second * 1000) <= 2), "{heard:?}");
        // The film is one piece, also for players that are not Apple's, and the sound does not begin with the silence that
        // its encoder has put there.
        assert_eq!(edits(&out), [vec![(12_000, 0)], vec![(15_000, 2112)]]);
        assert_eq!(names(&dir), ["a.mp4", "b.mp4", "out.mp4", "sound.m4a"]);
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&fs::metadata(&out).unwrap()) & 0o777, 0o600);
    }

    #[tokio::test]
    async fn a_picture_without_a_sound_is_a_film_too() {
        let dir = folder("join-silent");
        let [a, out] = ["a.mp4", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50), (3000, 100)], 5000, false).await;
        fs::write(&out, "of a run that was killed").unwrap();
        join(vec![(0, a)], None, out.clone()).await.unwrap();
        assert_eq!(shown(&out, &[0, 4999]), (5000, vec![50, 100]));
        assert_eq!(edits(&out), [vec![(5000, 0)]]);
    }

    /// What a kill leaves of a part: its pieces so far, and perhaps half of the next one.
    #[tokio::test]
    async fn a_part_that_was_cut_off_is_shown_as_far_as_it_goes() {
        let dir = folder("join-killed");
        let [a, b, out] = ["a.mp4", "b.mp4", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50)], 4000, false).await;
        // It was killed in its first two seconds, before anything could be read of it.
        fs::write(&b, b"\0\0\0\x1cftypmp42\0\0\0\x01mp41mp42isom\0\0\0\x08wide\0\0\0\0mdat and some pictures").unwrap();
        assert_eq!(join(vec![(0, a.clone()), (4000, b.clone())], None, out.clone()).await, Ok(true));
        assert_eq!(shown(&out, &[3999]), (4000, vec![50]));
        sound(&dir.join("sound.m4a"), 5).await;
        assert_eq!(join(vec![(4000, b)], Some(dir.join("sound.m4a")), out.clone()).await, Ok(false), "a sound alone is no film");
        assert_eq!(names(&dir), ["a.mp4", "b.mp4", "sound.m4a"]);
    }

    /// Such as a power cut can leave. The others are worth a film all the same.
    #[tokio::test]
    async fn a_part_that_is_damaged_is_left_out() {
        let dir = folder("join-damaged");
        let [a, b, c, out] = ["a.mp4", "b.mp4", "c.mp4", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50)], 4000, false).await;
        part(&c, &[(0, 150)], 3000, false).await;
        let whole = fs::read(&a).unwrap();
        let table = whole.windows(4).position(|name| name == b"moov").unwrap();
        let mut cut = whole[..table + 40].to_vec();
        cut.resize(whole.len(), 0);
        for damaged in [b"\0\0\0\x10moov and then nothing".to_vec(), cut] {
            fs::write(&b, damaged).unwrap();
            assert_eq!(join(vec![(0, a.clone()), (4000, b.clone()), (8000, c.clone())], None, out.clone()).await, Ok(true));
            let (length, shades) = shown(&out, &[3999, 8000, 10_999]);
            assert_eq!((length, shades), (11_000, vec![50, 150, 150]));
            assert!(crate::logger::lines().iter().any(|line| line.contains("1 of 3 parts of a picture cannot be read")));
            // Alone it is an error, and it stays: perhaps somebody can mend it.
            assert!(join(vec![(4000, b.clone())], None, out.clone()).await.is_err());
        }
    }

    #[tokio::test]
    async fn what_cannot_be_read_is_an_error_and_leaves_no_film() {
        let dir = folder("join-broken");
        let [a, b, out] = ["a.mp4", "b.mp4", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50)], 4000, false).await;
        fs::write(&b, b"\0\0\0\x10moov and then nothing").unwrap();
        fs::write(dir.join("sound.m4a"), "no sound").unwrap();
        for (parts, sound) in [
            (vec![(0, b)], None),
            (vec![(0, a.clone())], Some(dir.join("sound.m4a"))),
            (vec![(0, a.clone())], Some(dir.join("none.m4a"))),
            (vec![(0, dir.join("none.mp4"))], None),
        ] {
            let error = join(parts, sound, out.clone()).await.unwrap_err();
            // It goes into the log.
            assert!(!error.contains("join-broken") || error.contains("afconvert"), "{error}");
        }
        assert_eq!(names(&dir), ["a.mp4", "b.mp4", "sound.m4a"]);
    }

    #[test]
    fn a_film_that_lacks_something_is_not_the_one_that_was_wanted() {
        let film = |picture, sound| Lengths { picture, sound };
        let expected = film(60_000, 90_000);
        assert!(film(60_010, 89_900).is_like(&expected));
        for lacks in [film(59_000, 90_000), film(60_000, 0), film(0, 90_000), film(60_000, 30_000)] {
            assert!(!lacks.is_like(&expected), "{lacks:?}");
        }
    }

    /// A slide that changes now and then, with four faces that never stand still and have the noise of a camera.
    fn busy(size: Size, n: u64) -> CFRetained<CVPixelBuffer> {
        let picture = grey(size, 220);
        let (width, height) = (size.width as usize, size.height as usize);
        unsafe {
            CVPixelBufferLockBaseAddress(&picture, CVPixelBufferLockFlags(0));
            let (row, plane) = (CVPixelBufferGetBytesPerRowOfPlane(&picture, 0), CVPixelBufferGetBaseAddressOfPlane(&picture, 0).cast::<u8>());
            let put = |x: usize, y: usize, shade: u8| *plane.add(y.min(height - 1) * row + x.min(width - 1)) = shade;
            // Lines of letters.
            let slide = (n / 300) as usize;
            for y in (60..height - 60).filter(|y| y % 28 < 12) {
                for x in 60..width * 3 / 4 {
                    if (x * 7 + y / 28 * 13 + slide * 31) % 11 < 4 && (x / 9 + y / 28 + slide) % 5 != 0 {
                        put(x, y, 40);
                    }
                }
            }
            for face in 0..4 {
                let (top, left) = (40 + face * (height - 80) / 4, width * 3 / 4 + 40);
                let mut noise = n * 4 + face as u64 + 1;
                let sway = ((n as f64 / 7.0 + face as f64).sin() * 14.0 + 14.0) as usize;
                for y in 0..height / 5 {
                    for x in 0..width / 6 {
                        noise = noise.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        put(left + x + sway, top + y, (90 + (x + y + sway) * 100 / (width / 6 + height / 5) + (noise >> 60) as usize) as u8);
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(&picture, CVPixelBufferLockFlags(0));
        }
        picture
    }

    /// Seconds of processor time that the programs with this name have used so far.
    fn used(name: &str) -> f64 {
        let list = std::process::Command::new("ps").args(["-A", "-o", "time=,command="]).output().unwrap().stdout;
        let seconds = |time: &str| time.split(':').fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap_or(0.0));
        String::from_utf8_lossy(&list).lines().filter(|line| line.contains(name)).map(|line| seconds(line.trim().split(' ').next().unwrap())).sum()
    }

    /// What a call costs: `cargo test --lib what_an_hour_costs -- --ignored --nocapture`. With MEETINGLY_FILM_OUT
    /// the film stays in that folder, with its sound.
    #[tokio::test]
    #[ignore = "measures, and takes some minutes"]
    async fn what_an_hour_costs() {
        const SIZE: Size = Size { width: 1920, height: 1200 };
        let dir = std::env::var("MEETINGLY_FILM_OUT").map_or_else(|_| folder("an-hour"), PathBuf::from);
        fs::create_dir_all(&dir).unwrap();
        let ring: Vec<_> = (0..40).map(|n| busy(SIZE, n)).collect();
        let me = std::env::current_exe().unwrap().to_string_lossy().into_owned();

        // In real time, 10 pictures a second.
        let began = Instant::now();
        let clock: Clock = Arc::new(move || Some(began.elapsed().as_millis() as u64));
        let film = Film::begin(&dir.join("load.mp4"), SIZE, clock, || panic!("it broke")).unwrap();
        let show = film.projector();
        let before = (used(&me), used("VTEncoder"));
        for n in 0..300 {
            show(&ring[n % ring.len()]);
            tokio::time::sleep(Duration::from_millis((n as u64 + 1) * 100).saturating_sub(began.elapsed())).await;
        }
        let (ours, encoder) = (used(&me) - before.0, used("VTEncoder") - before.1);
        film.end(false).await.unwrap();
        fs::remove_file(dir.join("load.mp4")).unwrap();
        println!("writing 10 pictures a second for 30 s takes {:.1}% of a core in the app and {:.1}% in the encoder's own process", ours / 0.3, encoder / 0.3);

        // An hour in three parts, as fast as the encoder takes the pictures.
        let mut parts = vec![];
        for from in [0, 1_200_000, 2_400_000] {
            let (hand, file) = (Hand::default(), dir.join(format!("picture-{from:09}.mp4")));
            let film = Film::begin(&file, SIZE, hand.clock(), || panic!("it broke")).unwrap();
            let show = film.projector();
            for n in 0..12_000u64 {
                hand.set(n * 100);
                if n % 300 < 40 && from == 0 { show(&busy(SIZE, n)) } else { show(&ring[n as usize % ring.len()]) }
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
            hand.set(1_200_000);
            film.end(false).await.unwrap();
            parts.push((from, file));
        }
        let size = |file: &PathBuf| fs::metadata(file).unwrap().len() / 1_000_000;
        let picture: u64 = parts.iter().map(|(_, file)| size(file)).sum();
        let (sound_of_it, out) = (dir.join("sound.m4a"), dir.join("meeting.mp4"));
        sound(&sound_of_it, 3600).await;
        let began = Instant::now();
        join(parts.clone(), Some(sound_of_it.clone()), out.clone()).await.unwrap();
        println!("an hour: {picture} MB of pictures, {} MB of sound, a film of {} MB, put together in {} ms", size(&sound_of_it), size(&out), began.elapsed().as_millis());
        parts.iter().for_each(|(_, file)| fs::remove_file(file).unwrap());
    }
}
