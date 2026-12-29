//! recording://localhost/<meeting id>/sound and /video: how the page plays the recording of a stored meeting. Only the
//! app's own windows get an answer, and only files of recordings/ are one.
//!
//! WebKit asks for exact parts: the bytes 0 and 1, then each table at the beginning or the end of the file, and then
//! packets of sound or single pictures. When an answer is shorter than its question, it asks once more and gives up. So a
//! part is answered whole. Only one of more than MOST is cut, because the answer is in the memory and a video can have
//! gigabytes.
//!
//! "?bytes=" says how large the recording was when the page opened it. After a meeting its sound is packed into a smaller
//! file. The page may still be playing the old one then, and the places in that would be noise in the new one. It gets
//! nothing until it has asked for the meeting again.

use crate::app::App;
use crate::meetings::MeetingStore;
use crate::recordings::Recordings;
use crate::windows::{is_app_url, WindowManager};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use tauri::http::{header, Request, Response, StatusCode, Uri};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "recording";
/// The longest parts that WebKit was seen to ask for: 4.05 MB, a table of 18 hours of sound, and 2 MB, a picture 1920 wide
/// that is nothing but noise.
const MOST: u64 = 16 * 1024 * 1024;

/// For Tauri's `register_asynchronous_uri_scheme_protocol`. It is called on the thread of the windows, and the disk can
/// be slow.
pub fn serve<R: Runtime>(from: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let (handle, label) = (from.app_handle().clone(), from.webview_label().to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let page = handle.get_webview_window(&label).and_then(|window| window.url().ok());
        let app = handle.try_state::<Arc<App>>().filter(|_| page.is_some_and(|page| is_ours(&label, &page)));
        let range = request.headers().get(header::RANGE).and_then(|range| range.to_str().ok());
        responder.respond(match app {
            Some(app) => answer(request.uri(), range, &app.meetings, &app.recordings),
            None => nothing(StatusCode::FORBIDDEN),
        });
    });
}

/// Whether one of the app's windows asks, with the app's own page in it.
fn is_ours(label: &str, page: &tauri::Url) -> bool {
    WindowManager::kind_of(label).is_some() && is_app_url(page)
}

fn nothing(status: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(vec![]);
    *response.status_mut() = status;
    response
}

/// The file that this address stands for, and its kind. None when there is no such thing.
fn file_at(address: &Uri, meetings: &MeetingStore, recordings: &Recordings) -> Option<(File, &'static str)> {
    let (id, part) = address.path().strip_prefix('/')?.split_once('/')?;
    // Only of a meeting in the archive: another one is still going on, or lost.
    let files = meetings.read(|all| all.iter().any(|m| m.id == id)).then(|| recordings.files(id))?;
    let path = match part {
        "sound" => files.sound?,
        "video" => files.video?,
        _ => return None,
    };
    let kind = match path.extension()?.to_str()? {
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        _ => "video/mp4",
    };
    let file = File::open(path).ok()?;
    // Asked with the file open: when another one takes its place from now on, this one can still be read.
    let is_the_same = |bytes: &str| recordings.of(id).is_some_and(|now| now.bytes.to_string() == bytes);
    let expected = address.query().and_then(|query| query.strip_prefix("bytes="));
    expected.is_none_or(is_the_same).then_some((file, kind))
}

enum Asked {
    Whole,
    Part(Range<u64>),
    /// None of it is in the file.
    Beyond,
}

/// Which bytes the Range header asks for (RFC 9110, 14.1.2). One that cannot be read, or has several ranges, counts as
/// none.
fn asked(range: Option<&str>, length: u64) -> Asked {
    let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().unwrap_or(u64::MAX));
    let Some((first, last)) = range.and_then(|range| range.trim().strip_prefix("bytes=")?.split_once('-')) else { return Asked::Whole };
    let (from, to) = match (first, last) {
        ("", "") => return Asked::Whole,
        ("", last) => match number(last) {
            Some(0) => return Asked::Beyond,
            Some(last) => (length.saturating_sub(last), u64::MAX),
            None => return Asked::Whole,
        },
        (first, last) => match (number(first), if last.is_empty() { Some(u64::MAX) } else { number(last) }) {
            (Some(from), Some(to)) if from <= to => (from, to),
            _ => return Asked::Whole,
        },
    };
    if from < length { Asked::Part(from..to.min(length - 1) + 1) } else { Asked::Beyond }
}

fn answer(address: &Uri, range: Option<&str>, meetings: &MeetingStore, recordings: &Recordings) -> Response<Vec<u8>> {
    let Some((file, kind)) = file_at(address, meetings, recordings) else { return nothing(StatusCode::NOT_FOUND) };
    let length = file.metadata().map_or(0, |it| it.len());
    let (status, part) = match asked(range, length) {
        Asked::Whole if length <= MOST => (StatusCode::OK, 0..length),
        // Too long for one answer, so it is answered like "bytes=0-".
        Asked::Whole => (StatusCode::PARTIAL_CONTENT, 0..MOST),
        Asked::Part(part) => (StatusCode::PARTIAL_CONTENT, part.start..part.end.min(part.start + MOST)),
        Asked::Beyond => {
            let refused = Response::builder().status(StatusCode::RANGE_NOT_SATISFIABLE).header(header::CONTENT_RANGE, format!("bytes */{length}"));
            return refused.body(vec![]).unwrap_or_else(|_| nothing(StatusCode::RANGE_NOT_SATISFIABLE));
        }
    };
    let bytes = match read(file, &part) {
        Ok(bytes) => bytes,
        Err(e) => {
            crate::warn!("recordings", "a recording cannot be played: {e}");
            return nothing(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    // What is deleted here must not live on in a cache of WebKit.
    let mut response = Response::builder().status(status).header(header::CACHE_CONTROL, "no-store").header(header::ACCEPT_RANGES, "bytes");
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(header::CONTENT_RANGE, format!("bytes {}-{}/{length}", part.start, part.end - 1));
    }
    let response = response.header(header::CONTENT_TYPE, kind).header(header::CONTENT_LENGTH, bytes.len()).body(bytes);
    response.unwrap_or_else(|_| nothing(StatusCode::INTERNAL_SERVER_ERROR))
}

/// These bytes, and an error when the file has fewer.
fn read(mut file: File, part: &Range<u64>) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(part.start))?;
    let mut bytes = vec![0; (part.end - part.start) as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::Meeting;
    use crate::settings::{Meta, SettingsStore};
    use crate::sound_file::{LONGEST, SAMPLE};
    use crate::test_dir::test_dir;
    use std::path::PathBuf;

    const ID: &str = "meeting_1_a";

    struct Desk {
        dir: PathBuf,
        meetings: MeetingStore,
        recordings: Arc<Recordings>,
    }

    /// A stored meeting with a recording of these files, and one that the archive does not have.
    fn desk(files: &[(&str, &[u8])]) -> Desk {
        let dir = test_dir("address");
        for id in [ID, "meeting_2_unknown"] {
            let folder = dir.join("recordings").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            files.iter().for_each(|(name, content)| std::fs::write(folder.join(name), content).unwrap());
        }
        let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
        let meetings = MeetingStore::new(dir.join("meetings.json"));
        meetings.save(Meeting { id: ID.into(), ..Default::default() }, false);
        Desk { recordings: Recordings::new(dir.join("recordings"), settings), meetings, dir }
    }

    /// What a part of an answer is: its status, Content-Range, Content-Type, and its bytes.
    type Got = (u16, Option<String>, Option<String>, Vec<u8>);

    impl Desk {
        fn get(&self, address: &str, range: Option<&str>) -> Got {
            let answer = answer(&address.parse().unwrap(), range, &self.meetings, &self.recordings);
            let text = |name| answer.headers().get(name).map(|value| value.to_str().unwrap().to_string());
            if answer.status().is_success() {
                assert_eq!(text(header::CONTENT_LENGTH), Some(answer.body().len().to_string()));
                assert_eq!((text(header::ACCEPT_RANGES).as_deref(), text(header::CACHE_CONTROL).as_deref()), (Some("bytes"), Some("no-store")));
            } else {
                assert!(answer.body().is_empty());
            }
            (answer.status().as_u16(), text(header::CONTENT_RANGE), text(header::CONTENT_TYPE), answer.into_body())
        }
        fn status(&self, address: &str) -> u16 {
            self.get(address, None).0
        }
    }

    fn sound() -> String {
        format!("recording://localhost/{ID}/sound")
    }

    #[test]
    fn a_range_gives_these_bytes_and_says_which_they_are() {
        let file: Vec<u8> = (0..100).collect();
        let d = desk(&[("sound.m4a", &file)]);
        for (range, from, to) in [
            ("bytes=0-1", 0, 1), // WebKit's first question
            ("bytes=10-19", 10, 19),
            ("bytes=90-", 90, 99),
            ("bytes=0-", 0, 99),
            ("bytes=99-99", 99, 99),
            ("bytes=-10", 90, 99),
            ("bytes=95-200", 95, 99),
            ("bytes=-200", 0, 99),
            ("bytes=0-99999999999999999999999", 0, 99),
        ] {
            let expected = (206, Some(format!("bytes {from}-{to}/100")), Some("audio/mp4".to_string()), file[from..=to].to_vec());
            assert_eq!(d.get(&sound(), Some(range)), expected, "{range}");
        }
        for beyond in ["bytes=100-", "bytes=100-200", "bytes=-0", "bytes=99999999999999999999999-"] {
            assert_eq!(d.get(&sound(), Some(beyond)), (416, Some("bytes */100".into()), None, vec![]), "{beyond}");
        }
        // The whole file, when no part was asked for, or nobody can tell which.
        for none in [None, Some("bytes=5-3"), Some("bytes=0-1,5-6"), Some("bytes="), Some("bytes=-"), Some("bytes=+1-2"), Some("bytes=a-b"), Some("lines=0-1"), Some("")] {
            assert_eq!(d.get(&sound(), none), (200, None, Some("audio/mp4".into()), file.clone()), "{none:?}");
        }
        assert_eq!(desk(&[("sound.m4a", b"")]).get(&sound(), Some("bytes=0-1")).0, 416);
    }

    #[test]
    fn a_range_is_answered_whole_because_webkit_never_asks_for_the_rest_of_it() {
        // The sizes of all packets, at which an m4a begins: 4 bytes for each 1024 samples of the longest sound there is.
        let table = (LONGEST / SAMPLE).div_ceil(1024) * 4;
        let file: Vec<u8> = (0..table + 5000).map(|i| (i % 251) as u8).collect();
        let d = desk(&[("sound.m4a", &file)]);
        let (from, to) = (588, 588 + table as usize - 1);
        let (status, range, _, bytes) = d.get(&sound(), Some(&format!("bytes={from}-{to}")));
        assert_eq!((status, range), (206, Some(format!("bytes {from}-{to}/{}", file.len()))));
        assert!(table > 4_000_000 && bytes == file[from..=to]);
    }

    #[test]
    fn a_film_of_gigabytes_is_never_in_the_memory() {
        let d = desk(&[("meeting.mp4", b"")]);
        let length = 5_000_000_000;
        // It takes no room on the disk.
        File::options().write(true).open(d.dir.join("recordings").join(ID).join("meeting.mp4")).unwrap().set_len(length).unwrap();
        for (range, from) in [(None, 0), (Some("bytes=0-"), 0), (Some("bytes=0-4999999999"), 0), (Some("bytes=4000000000-"), 4_000_000_000)] {
            let (status, answered, _, bytes) = d.get(&format!("recording://localhost/{ID}/video"), range);
            assert_eq!((status, answered, bytes.len() as u64), (206, Some(format!("bytes {from}-{}/{length}", from + MOST - 1)), MOST), "{range:?}");
        }
    }

    #[test]
    fn a_sound_that_is_not_packed_yet_plays_too() {
        let wav = [&crate::sound_file::header(8)[..], &[1; 8]].concat();
        let d = desk(&[("sound.wav", &wav)]);
        assert_eq!(d.get(&sound(), Some("bytes=0-1")), (206, Some("bytes 0-1/52".into()), Some("audio/wav".into()), b"RI".to_vec()));
        assert_eq!(d.status(&format!("recording://localhost/{ID}/video")), 404);
    }

    #[test]
    fn only_the_recordings_of_stored_meetings_are_there() {
        let d = desk(&[("sound.m4a", b"sound"), ("meeting.mp4", b"video"), ("people.open", b"")]);
        std::fs::create_dir_all(d.dir.join("elsewhere")).unwrap();
        std::fs::write(d.dir.join("elsewhere").join("sound.m4a"), "not a recording").unwrap();
        std::fs::write(d.dir.join("sound.m4a"), "not a recording").unwrap();
        assert_eq!((d.status(&sound()), d.status(&format!("recording://localhost/{ID}/video"))), (200, 200));
        for path in [
            "", "/", "/sound", "//sound", &format!("/{ID}"), &format!("/{ID}/"), &format!("/{ID}/people.open"), &format!("/{ID}/sound.m4a"), &format!("/{ID}/sound/"), &format!("//{ID}/sound"),
            "/meeting_2_unknown/sound", "/meeting_3_none/sound", "/../sound", "/./sound", "/../elsewhere/sound", "/%2e%2e/sound", "/..%2felsewhere/sound", &format!("/{ID}/../../elsewhere/sound"),
            &format!("/{ID}%00/sound"), "/meetings.json", "/../meetings.json",
        ] {
            assert_eq!(d.status(&format!("recording://localhost{path}")), 404, "{path}");
        }
        // Another one than the page has opened: the sound was packed meanwhile, or a part was deleted.
        for (bytes, status) in [("10", 200), ("11", 404), ("", 404), ("x", 404)] {
            assert_eq!(d.status(&format!("{}?bytes={bytes}", sound())), status, "{bytes}");
        }
        d.meetings.delete(ID);
        assert_eq!(d.status(&sound()), 404);
    }

    #[test]
    fn a_page_that_is_not_the_apps_gets_nothing() {
        let ours = |label: &str, page: &str| is_ours(label, &page.parse().unwrap());
        assert!(ours("chat", "tauri://localhost/index.html#chat") && ours("main", "tauri://localhost/index.html"));
        assert!(!ours("chat", "https://example.com/") && !ours("chat", "tauri://example.com/") && !ours("chat", "about:blank"));
        assert!(!ours("other", "tauri://localhost/index.html"));
    }
}
