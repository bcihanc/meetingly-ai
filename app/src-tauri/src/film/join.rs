//! One film of the parts of a picture and a sound. Nothing is encoded again, so an hour takes a second or two, and as much
//! room as the parts.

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

/// 18 hours take less than a minute, so whatever takes this long hangs.
const LIMIT: Duration = Duration::from_secs(15 * 60);
/// How far a track of the film may be from what it was made of, in ms.
const TOLERANCE_MS: u64 = 250;

/// Makes `out` of these parts, each with its place in ms, in order, and of the sound, which begins at 0. It is an error when
/// a track is not as long as expected. An error is for the log, and leaves no file.
pub async fn join(parts: Vec<(u64, PathBuf)>, sound: Option<PathBuf>, out: PathBuf) -> Result<(), String> {
    let explicit = out.with_extension("sound.mp4");
    let _ = (fs::remove_file(&out), fs::remove_file(&explicit)); // of a run that was killed
    let joined = join_with(parts, sound, &explicit, &out).await;
    let _ = fs::remove_file(&explicit);
    joined.inspect_err(|_| drop(fs::remove_file(&out)))
}

async fn join_with(parts: Vec<(u64, PathBuf)>, sound: Option<PathBuf>, explicit: &Path, out: &Path) -> Result<(), String> {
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
    if got.is_like(&expected) { Ok(()) } else { Err(format!("{expected:?} became {got:?}")) }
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

fn compose(parts: &[(u64, PathBuf)], sound: Option<&Path>, out: &Path) -> Result<(Lengths, Export), String> {
    let mut expected = Lengths { picture: 0, sound: 0 };
    // Safety: all of this belongs to this thread, until the export goes on by itself. The files stay until it is done.
    unsafe {
        let film = AVMutableComposition::composition();
        let new_track = |kind| film.addMutableTrackWithMediaType_preferredTrackID(kind, kCMPersistentTrackID_Invalid).ok_or("no track");
        let picture = new_track(known(AVMediaTypeVideo))?;
        for (place, file) in parts {
            if !has_pictures(file).map_err(|e| e.kind().to_string())? {
                continue;
            }
            let part = asset(file);
            let track = track(&part, known(AVMediaTypeVideo)).ok_or("a part cannot be read")?;
            // Never into the part before.
            let place = expected.picture.max(*place);
            picture.insertTimeRange_ofTrack_atTime_error(track.timeRange(), &track, ms(place)).map_err(|e| told(Some(&e)))?;
            expected.picture = place + to_ms(track.timeRange().duration.seconds());
        }
        if expected.picture == 0 {
            return Err("there is no picture in it".into());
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
    use crate::film::tests::{part, shown};
    use crate::sound_file::{half_packed, header, right_side, SAMPLES};
    use crate::test_dir::test_dir;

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
        join(vec![(0, a.clone()), (4000, b.clone())], None, out.clone()).await.unwrap();
        assert_eq!(shown(&out, &[3999]), (4000, vec![50]));
        assert_eq!(join(vec![(4000, b)], None, out.clone()).await.unwrap_err(), "there is no picture in it");
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn what_cannot_be_read_is_an_error_and_leaves_no_film() {
        let dir = folder("join-broken");
        let [a, b, out] = ["a.mp4", "b.mp4", "out.mp4"].map(|name| dir.join(name));
        part(&a, &[(0, 50)], 4000, false).await;
        fs::write(&b, b"\0\0\0\x10moov and then nothing").unwrap();
        fs::write(dir.join("sound.m4a"), "no sound").unwrap();
        for (parts, sound) in [
            (vec![(0, a.clone()), (4000, b)], None),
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
}
