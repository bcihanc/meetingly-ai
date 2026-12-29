//! What the computer plays, on a Mac (14.2 and newer): a tap on the sound of all programs but this one. It is one stream
//! of its own, whatever device plays it. A loopback on the output device is no way: cpal opens the microphone of a
//! device that has one, and most headsets on a cable are one device for both directions.
//!
//! A tap is read through a device that holds nothing else, private to this process. The output device stays out of it,
//! because its microphone would come along, and with some USB devices no sound comes then. The tap runs all the time, and
//! hands out silence while nothing plays.
//! `make` never asks the user anything. `listen` does, the first time, and waits for the answer. Without the permission
//! there is no error either: every sample is zero.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceUID, kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyStreamFormat, kAudioDevicePropertyTransportType,
    kAudioDeviceTransportTypeAirPlay, kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE, kAudioDeviceTransportTypeBuiltIn,
    kAudioDeviceTransportTypeContinuityCaptureWired, kAudioDeviceTransportTypeContinuityCaptureWireless, kAudioDeviceTransportTypeDisplayPort, kAudioDeviceTransportTypeHDMI,
    kAudioDeviceTransportTypeThunderbolt, kAudioDeviceTransportTypeUSB, kAudioDeviceTransportTypeVirtual, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput, kAudioObjectSystemObject, kAudioObjectUnknown,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertySelector, CATapDescription, CATapMuteBehavior,
};
use objc2_core_audio_types::{kAudioFormatFlagIsFloat, kAudioFormatLinearPCM, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSOperatingSystemVersion, NSProcessInfo, NSString};
use std::ffi::{c_void, CStr};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Gets the sound, as interleaved samples and their number of channels, on Core Audio's own thread.
pub type Take = Box<dyn Fn(&[f32], usize) + Send + Sync>;

/// A device that has just been made is not ready at once, and started too early it stays silent.
const ALIVE_WITHIN: Duration = Duration::from_secs(1);

/// How the name of every such device begins. This process sees them among its own devices.
pub const UID: &str = "com.meetingly.tap.";

/// macOS waits this long for the answer to its question. After that Core Audio fails for this process, whatever it is
/// asked, until the process starts anew (so says Chromium's catap_audio_input_stream.mm).
const ANSWER_WITHIN: Duration = Duration::from_secs(59);
static UNANSWERED: AtomicBool = AtomicBool::new(false);

/// Whether the user has let the question pass, so that only a new start of the app helps.
pub fn is_unanswered() -> bool {
    UNANSWERED.load(Ordering::SeqCst)
}

/// The taps that are not completely gone yet.
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// A property of an object of Core Audio. None when there is none, or none of this size.
///
/// # Safety
/// `T` is the type that this property has. `about`, which says what the question is about where the object alone does not,
/// is the address and the size of what the property asks for there.
pub(crate) unsafe fn property<T: Copy>(object: AudioObjectID, selector: AudioObjectPropertySelector, about: Option<(*const c_void, usize)>, empty: T) -> Option<T> {
    // The format of a device is that of what it hands out, and here that is its input.
    let scope = if selector == kAudioDevicePropertyStreamFormat { kAudioObjectPropertyScopeInput } else { kAudioObjectPropertyScopeGlobal };
    let address = AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain };
    let (mut value, mut size) = (empty, size_of::<T>() as u32);
    let (about, about_size) = about.unwrap_or((std::ptr::null(), 0));
    // Safety: the caller vouches for the types, and `size` keeps Core Audio within the value.
    let status = unsafe { AudioObjectGetPropertyData(object, NonNull::from(&address), about_size as u32, about, NonNull::from(&mut size), NonNull::from(&mut value).cast()) };
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

fn default_output() -> Option<AudioObjectID> {
    // Safety: it is an AudioObjectID.
    let device = unsafe { property(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyDefaultOutputDevice, None, kAudioObjectUnknown) };
    device.filter(|id| *id != kAudioObjectUnknown)
}

/// The output that plays now, with its rate: a headset that changes one of them needs a new tap.
pub fn output() -> Option<String> {
    let device = default_output()?;
    // Safety: it is a CFString, which is an NSString, and Core Audio leaves it to us to let go of it.
    let uid = unsafe { Retained::from_raw(property(device, kAudioDevicePropertyDeviceUID, None, std::ptr::null_mut::<NSString>())?) }?;
    Some(format!("{uid} at {}", rate(device)?))
}

/// How the device with this UID is connected, when macOS says it. Asks the user nothing.
pub fn connection(uid: &str) -> Option<&'static str> {
    let uid = NSString::from_str(uid);
    let pointer: *const NSString = Retained::as_ptr(&uid);
    let about = (std::ptr::from_ref(&pointer).cast(), size_of_val(&pointer));
    // Safety: it is an AudioObjectID, asked for with the address of a CFString, which is an NSString. That one is still here.
    let device = unsafe { property(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyTranslateUIDToDevice, Some(about), kAudioObjectUnknown) };
    wire(device.filter(|id| *id != kAudioObjectUnknown)?)
}

/// The same for the output that plays now.
pub fn output_connection() -> Option<&'static str> {
    wire(default_output()?)
}

#[allow(non_upper_case_globals)]
fn wire(device: AudioObjectID) -> Option<&'static str> {
    // Safety: it is an UInt32.
    match unsafe { property(device, kAudioDevicePropertyTransportType, None, 0u32) }? {
        kAudioDeviceTransportTypeBuiltIn => Some("built-in"),
        kAudioDeviceTransportTypeUSB => Some("USB"),
        kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE => Some("Bluetooth"),
        kAudioDeviceTransportTypeContinuityCaptureWired | kAudioDeviceTransportTypeContinuityCaptureWireless => Some("iPhone"),
        kAudioDeviceTransportTypeHDMI | kAudioDeviceTransportTypeDisplayPort => Some("screen"),
        kAudioDeviceTransportTypeThunderbolt => Some("Thunderbolt"),
        kAudioDeviceTransportTypeAirPlay => Some("AirPlay"),
        kAudioDeviceTransportTypeVirtual => Some("virtual"),
        _ => None,
    }
}

fn rate(device: AudioObjectID) -> Option<u32> {
    // Safety: it is a Float64.
    unsafe { property(device, kAudioDevicePropertyNominalSampleRate, None, 0f64) }.map(|rate| rate.round() as u32).filter(|rate| *rate > 0)
}

fn check(what: &str, status: i32) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: error {status}")) }
}

/// The tap and the device that it is read through. Both go when this is dropped.
pub struct SystemTap(Parts);

/// What the reader hands the sound to. Emptied before the tap is taken back: a stop that fails or hangs leaves a reader
/// that still runs.
type Outlet = Mutex<Option<Take>>;

struct Parts {
    tap: AudioObjectID,
    device: AudioObjectID,
    reader: AudioDeviceIOProcID,
    outlet: *mut Outlet,
}

// Safety: the pointer is owned here, and Core Audio calls the function behind it on a thread of its own anyway.
unsafe impl Send for Parts {}

/// Whether this macOS has taps. The class is older than the functions, and a call of a function that is not there ends
/// the app. Users are told 14.6, as cpal says of its loopback: nobody has tried an older one.
pub fn is_possible() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion { majorVersion: 14, minorVersion: 2, patchVersion: 0 })
}

impl SystemTap {
    pub fn make() -> Result<SystemTap, String> {
        if !is_possible() {
            return Err("this version of macOS has no taps".into());
        }
        OPEN.fetch_add(1, Ordering::SeqCst);
        // From here on every way out takes back what was made.
        let mut made = SystemTap(Parts { tap: kAudioObjectUnknown, device: kAudioObjectUnknown, reader: None, outlet: std::ptr::null_mut() });
        let pid = std::process::id() as i32;
        // Safety: it is an AudioObjectID, asked for with a pid_t, which is an i32.
        let own = unsafe { property(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyTranslatePIDToProcessObject, Some((std::ptr::from_ref(&pid).cast(), size_of_val(&pid))), kAudioObjectUnknown) }
            .filter(|id| *id != kAudioObjectUnknown);
        let own: Vec<_> = own.into_iter().map(NSNumber::new_u32).collect();
        // Safety: these take plain values, and the numbers are process objects, as this initializer wants them.
        let description = unsafe {
            let d = CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &NSArray::from_retained_slice(&own));
            d.setName(&NSString::from_str("Meetingly"));
            d.setPrivate(true);
            d.setMuteBehavior(CATapMuteBehavior::Unmuted);
            d
        };
        // Safety: both live until the call returns.
        check("the tap", unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut made.0.tap) })?;
        let uid = unsafe { description.UUID() }.UUIDString();
        let composition = composition(uid);
        // Safety: an NSDictionary is a CFDictionary, and this one has the keys and values that Core Audio describes.
        check("the device of the tap", unsafe { AudioHardwareCreateAggregateDevice(&*Retained::as_ptr(&composition).cast::<CFDictionary>(), NonNull::from(&mut made.0.device)) })?;
        let began = Instant::now();
        while !made.is_alive() {
            if began.elapsed() >= ALIVE_WITHIN {
                return Err("the device of the tap does not come up".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // `read` relies on this.
        match made.format() {
            Some(f) if f.mFormatID == kAudioFormatLinearPCM && f.mFormatFlags & kAudioFormatFlagIsFloat != 0 && f.mBitsPerChannel == 32 => Ok(made),
            other => Err(format!("the tap has another format: {other:?}")),
        }
    }

    fn format(&self) -> Option<AudioStreamBasicDescription> {
        // Safety: it is this struct of plain numbers, which can all be zero.
        unsafe { property(self.0.device, kAudioDevicePropertyStreamFormat, None, std::mem::zeroed()) }
    }

    /// The rate at which the samples come, as the device names it now. That can change once sound runs. The tap's own
    /// format says 48000 also when they do not.
    pub fn rate(&self) -> Option<u32> {
        rate(self.0.device)
    }

    pub fn is_alive(&self) -> bool {
        // Safety: it is an UInt32.
        unsafe { property(self.0.device, kAudioDevicePropertyDeviceIsAlive, None, 0u32) == Some(1) }
    }

    pub fn listen(&mut self, take: Take) -> Result<(), String> {
        self.0.outlet = Box::into_raw(Box::new(Mutex::new(Some(take))));
        let began = Instant::now();
        // Chromium learns here that the permission is missing: it writes the tap's description back, which fails then. That
        // write can bring up the question too, and until it is answered no program on the Mac has any sound.
        // Safety: the outlet stays until the reader is gone (`Parts::undo`).
        let listens = check("the reader", unsafe { AudioDeviceCreateIOProcID(self.0.device, Some(read), self.0.outlet.cast(), NonNull::from(&mut self.0.reader)) })
            .and_then(|_| check("the start", unsafe { AudioDeviceStart(self.0.device, self.0.reader) }));
        UNANSWERED.store(listens.is_err() && (is_unanswered() || began.elapsed() >= ANSWER_WITHIN), Ordering::SeqCst);
        listens
    }
}

/// The device that the tap is read through: the tap and no other device.
fn composition(tap: Retained<NSString>) -> Retained<NSDictionary<NSString, AnyObject>> {
    let key = |key: &CStr| NSString::from_str(&key.to_string_lossy());
    let yes = || Retained::<AnyObject>::from(NSNumber::new_bool(true));
    let tap: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_retained_objects(&[&*key(kAudioSubTapUIDKey), &*key(kAudioSubTapDriftCompensationKey)], &[tap.into(), yes()]);
    let entries: [(&CStr, Retained<AnyObject>); 5] = [
        (kAudioAggregateDeviceNameKey, NSString::from_str("Meetingly").into()),
        // One that was used before can still be on its way out.
        (kAudioAggregateDeviceUIDKey, NSString::from_str(&format!("{UID}{}", uuid::Uuid::new_v4())).into()),
        // Nobody else sees it, not even the sound settings, and it cannot outlive the process.
        (kAudioAggregateDeviceIsPrivateKey, yes()),
        // Else it waits for the first sound, and then a silent call looks like a device that is gone.
        (kAudioAggregateDeviceTapAutoStartKey, NSNumber::new_bool(false).into()),
        (kAudioAggregateDeviceTapListKey, NSArray::from_retained_slice(&[tap]).into()),
    ];
    let keys: Vec<_> = entries.iter().map(|(name, _)| key(name)).collect();
    NSDictionary::from_retained_objects(&keys.iter().map(|k| &**k).collect::<Vec<_>>(), &entries.map(|(_, value)| value))
}

/// Called by Core Audio for every piece of sound.
unsafe extern "C-unwind" fn read(_: AudioObjectID, _: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, outlet: *mut c_void) -> i32 {
    // Safety: the list has as many buffers as it says, each with 32-bit floats, and `outlet` is from `listen`.
    unsafe {
        let count = input.as_ref().mNumberBuffers as usize;
        if count > 0 {
            // Should there ever be another device in it, its microphone comes first and the tap last.
            let buffer = &*(&raw const (*input.as_ptr()).mBuffers).cast::<objc2_core_audio_types::AudioBuffer>().add(count - 1);
            if !buffer.mData.is_null() {
                let samples = std::slice::from_raw_parts(buffer.mData.cast::<f32>(), buffer.mDataByteSize as usize / size_of::<f32>());
                if let Some(take) = (*outlet.cast::<Outlet>()).lock().ok().as_deref().and_then(Option::as_ref) {
                    take(samples, buffer.mNumberChannels.max(1) as usize);
                }
            }
        }
    }
    0
}

impl Parts {
    /// Nothing is handed on after this, whatever the reader does.
    fn close(&self) {
        // Safety: it is from `listen` and still there.
        if let Some(Ok(mut take)) = unsafe { self.outlet.as_ref() }.map(Mutex::lock) {
            *take = None;
        }
    }

    fn undo(self) {
        // Safety: each of these was made in `make` or `listen`, or is still the empty value. In this order the reader is
        // gone before what it writes to.
        unsafe {
            let stopped = self.reader.is_none() || [AudioDeviceStop(self.device, self.reader), AudioDeviceDestroyIOProcID(self.device, self.reader)] == [0, 0];
            if self.device != kAudioObjectUnknown {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if self.tap != kAudioObjectUnknown {
                AudioHardwareDestroyProcessTap(self.tap);
            }
            // A reader that did not stop may look at it once more. It is a few bytes, and then they stay.
            if stopped && !self.outlet.is_null() {
                drop(Box::from_raw(self.outlet));
            }
        }
    }
}

impl Drop for SystemTap {
    fn drop(&mut self) {
        let nothing = Parts { tap: kAudioObjectUnknown, device: kAudioObjectUnknown, reader: None, outlet: std::ptr::null_mut() };
        let parts = std::mem::replace(&mut self.0, nothing);
        parts.close();
        // On a thread of its own: these calls can hang when a headset is gone, and whoever drops this has the microphone
        // to look after.
        let undone = std::thread::Builder::new().name("audio-tap-end".into()).spawn(move || {
            parts.undo();
            OPEN.fetch_sub(1, Ordering::SeqCst);
        });
        if let Err(e) = undone {
            crate::warn!("audio", "a tap could not be taken back: {e}");
        }
    }
}

/// Before the app ends. A tap that hangs is not waited for longer than this: it goes with the process.
pub fn wait_until_gone(limit: Duration) {
    let began = Instant::now();
    while OPEN.load(Ordering::SeqCst) > 0 && began.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_audio_types::AudioBuffer;
    use std::sync::Arc;

    #[test]
    fn the_tap_is_read_through_a_private_device_that_holds_nothing_else() {
        let made = || composition(NSString::from_str("the tap"));
        let first = made();
        let get = |key: &CStr| first.objectForKey(&NSString::from_str(&key.to_string_lossy()));
        let number = |key: &CStr| get(key).and_then(|v| v.downcast::<NSNumber>().ok()).map(|n| n.as_i32());
        assert_eq!((number(kAudioAggregateDeviceIsPrivateKey), number(kAudioAggregateDeviceTapAutoStartKey)), (Some(1), Some(0)));
        // With the headset in it, its microphone would be the first stream.
        for device in [objc2_core_audio::kAudioAggregateDeviceSubDeviceListKey, objc2_core_audio::kAudioAggregateDeviceMainSubDeviceKey] {
            assert!(get(device).is_none(), "{device:?}");
        }
        assert_eq!(get(kAudioAggregateDeviceTapListKey).unwrap().downcast::<NSArray>().unwrap().count(), 1);
        let uid = |d: &NSDictionary<NSString, AnyObject>| d.objectForKey(&NSString::from_str(&kAudioAggregateDeviceUIDKey.to_string_lossy())).unwrap().downcast::<NSString>().unwrap().to_string();
        assert_ne!(uid(&first), uid(&made()), "a new one does not meet the one before it");
    }

    #[test]
    fn of_several_streams_the_last_one_is_the_tap() {
        #[repr(C)]
        struct List {
            count: u32,
            buffers: [AudioBuffer; 2],
        }
        let (mut microphone, mut tap) = ([0.9f32; 2], [0.1f32, 0.3, 0.2, 0.4]);
        let buffer = |samples: &mut [f32], channels| AudioBuffer { mNumberChannels: channels, mDataByteSize: size_of_val(samples) as u32, mData: samples.as_mut_ptr().cast() };
        let mut list = List { count: 2, buffers: [buffer(&mut microphone, 1), buffer(&mut tap, 2)] };
        let heard = Arc::new(Mutex::new(vec![]));
        let log = heard.clone();
        let outlet: Outlet = Mutex::new(Some(Box::new(move |samples, channels| log.lock().unwrap().push((samples.to_vec(), channels)))));
        let parts = Parts { tap: kAudioObjectUnknown, device: kAudioObjectUnknown, reader: None, outlet: Box::into_raw(Box::new(outlet)) };
        let call = |list: &mut List| {
            let list = NonNull::from(list).cast();
            let now = NonNull::dangling(); // not looked at
            assert_eq!(unsafe { read(0, now, list, now, list, now, parts.outlet.cast()) }, 0);
        };
        call(&mut list);
        let samples = std::mem::replace(&mut list.buffers[1].mData, std::ptr::null_mut());
        call(&mut list);
        list.count = 0;
        call(&mut list);
        assert_eq!(*heard.lock().unwrap(), [(vec![0.1, 0.3, 0.2, 0.4], 2)]);
        // A reader that goes on after the end finds nobody, and what it handed the sound to is free.
        (list.count, list.buffers[1].mData) = (2, samples);
        parts.close();
        call(&mut list);
        assert_eq!((heard.lock().unwrap().len(), Arc::strong_count(&heard)), (1, 1));
        parts.undo();
    }

    /// Makes a real tap and its device, and takes both back. It does not listen, so macOS asks nothing and records
    /// nothing: `cargo test --lib a_real_tap -- --ignored --nocapture`.
    #[test]
    #[ignore = "makes a device on this computer"]
    fn a_real_tap_leaves_the_devices_as_they_were() {
        use cpal::traits::{DeviceTrait, HostTrait};
        let ours = || cpal::default_host().devices().unwrap().filter_map(|d| d.id().ok()).map(|id| id.id().to_string()).collect::<Vec<_>>();
        // What another program sees, such as the sound settings.
        let theirs = || String::from_utf8(std::process::Command::new("system_profiler").arg("SPAudioDataType").output().unwrap().stdout).unwrap();
        let (before, seen) = (ours(), theirs());
        println!("the output: {:?}\nbefore: {before:?}", output());
        let tap = SystemTap::make().unwrap();
        println!("while it is there: {:?}, at {:?} Hz, {:?}", ours(), tap.rate(), tap.format());
        assert_eq!((ours().len(), tap.is_alive(), tap.rate().is_some()), (before.len() + 1, true, true));
        assert_eq!(theirs(), seen, "nobody else sees it");
        let microphones: Vec<_> = crate::audio_capture::list_inputs().into_iter().map(|input| input.label).collect();
        println!("microphones to choose: {microphones:?}");
        assert!(!microphones.contains(&"Meetingly".to_string()));
        let began = Instant::now();
        drop(tap);
        wait_until_gone(Duration::from_secs(5));
        println!("taken back after {:?}", began.elapsed());
        // macOS removes the device a moment after it was told to.
        while ours() != before && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("gone after {:?}: {:?}", began.elapsed(), ours());
        assert_eq!((OPEN.load(Ordering::SeqCst), ours(), theirs()), (0, before, seen));
    }
}
