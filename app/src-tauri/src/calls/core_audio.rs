//! The list that Core Audio keeps of the programs that use sound, and which of them have a microphone open.
//!
//! It is only read. Nothing in here makes a tap, a device or a stream, so macOS asks nobody for a permission. A program
//! can go between two questions, and then every answer about it is an error. That counts as "not there", without a line
//! in the log: the list is read every two seconds.

use super::Microphones;
use crate::system_tap::property;
use objc2::rc::{autoreleasepool, Retained};
use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioObjectUnknown, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningInput, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
};
use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo, NSString};
use std::ptr::NonNull;

/// The properties came with macOS 14.4.
pub fn is_possible() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion { majorVersion: 14, minorVersion: 4, patchVersion: 0 })
}

pub struct CoreAudio;

impl Microphones for CoreAudio {
    fn holders(&self) -> Vec<String> {
        // The strings would else stay as long as the thread that asks, and that is as long as the app.
        autoreleasepool(|_| processes().into_iter().filter(|process| uses_a_microphone(*process)).filter_map(bundle_id).collect())
    }
}

/// Every program that has to do with sound, as Core Audio numbers them. Empty when it does not answer.
fn processes() -> Vec<AudioObjectID> {
    let system = kAudioObjectSystemObject as AudioObjectID;
    let address = AudioObjectPropertyAddress { mSelector: kAudioHardwarePropertyProcessObjectList, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain };
    let mut size = 0u32;
    // Safety: `size` is an UInt32, as Core Audio wants it here.
    let status = unsafe { AudioObjectGetPropertyDataSize(system, NonNull::from(&address), 0, std::ptr::null(), NonNull::from(&mut size)) };
    let mut processes = vec![kAudioObjectUnknown; if status == 0 { size as usize / size_of::<AudioObjectID>() } else { 0 }];
    if processes.is_empty() {
        return processes;
    }
    let mut size = size_of_val(&processes[..]) as u32;
    // Safety: `size` keeps Core Audio within the list. It says afterwards how much of it is filled.
    let status = unsafe { AudioObjectGetPropertyData(system, NonNull::from(&address), 0, std::ptr::null(), NonNull::from(&mut size), NonNull::from(&mut processes[..]).cast()) };
    processes.truncate(if status == 0 { size as usize / size_of::<AudioObjectID>() } else { 0 });
    processes
}

fn uses_a_microphone(process: AudioObjectID) -> bool {
    // Safety: it is an UInt32.
    unsafe { property(process, kAudioProcessPropertyIsRunningInput, None, 0u32) == Some(1) }
}

fn bundle_id(process: AudioObjectID) -> Option<String> {
    // Safety: it is a CFString, which is an NSString, and Core Audio leaves it to us to let go of it.
    let id = unsafe { Retained::from_raw(property(process, kAudioProcessPropertyBundleID, None, std::ptr::null_mut::<NSString>())?) }?;
    Some(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Prints how many programs use sound now and how long a look takes, and nothing about any of them:
    /// `cargo test --lib a_real_look -- --ignored --nocapture`.
    #[test]
    #[ignore = "looks at this computer"]
    fn a_real_look_is_quick() {
        let first = Instant::now();
        CoreAudio.holders();
        let first = first.elapsed();
        let began = Instant::now();
        for _ in 0..200 {
            CoreAudio.holders();
        }
        println!("{} programs use sound. The first look took {} µs, 200 more {} µs each.", processes().len(), first.as_micros(), began.elapsed().as_micros() / 200);
    }
}
