//! Microphone capture at 16 kHz mono through the Windows wave mapper (winmm `waveIn`), which
//! converts from the device's own format, and on Linux through the recorder the system has
//! (`programs`). Other platforms report `Error::Unsupported`.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::thread::JoinHandle;

use crate::Error;

/// Longest recording; the microphone closes when it is reached.
pub const MAX_SECONDS: usize = 600;

/// A running recording; `stop` returns its samples.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    failed: Arc<OnceLock<&'static str>>,
    thread: Option<JoinHandle<Vec<f32>>>,
}

impl Recorder {
    /// Open the default microphone and start recording on a background thread.
    pub fn start() -> Result<Self, Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let failed = Arc::new(OnceLock::new());
        let (s, l, f) = (stop.clone(), level.clone(), failed.clone());
        let thread = std::thread::Builder::new()
            .name("bunshn-mic".into())
            .spawn(move || capture(&s, &l, &f, tx))?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                level,
                failed,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(Error::Mic("microphone thread ended".into())),
        }
    }

    /// Peak level of the last buffer, 0..1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Why nothing more is recorded, if it broke off. What was recorded before is kept.
    pub fn failed(&self) -> Option<&'static str> {
        self.failed.get().copied()
    }

    /// Stop and return the recorded 16 kHz samples.
    pub fn stop(mut self) -> Vec<f32> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Why this computer cannot record, as far as it shows before it is tried.
pub fn missing() -> Option<Error> {
    #[cfg(target_os = "linux")]
    if crate::programs::no_recorder() {
        return Some(Error::NoRecorder);
    }
    None
}

#[cfg(target_os = "linux")]
fn capture(
    stop: &AtomicBool,
    level: &AtomicU32,
    failed: &OnceLock<&'static str>,
    ready: std::sync::mpsc::Sender<Result<(), Error>>,
) -> Vec<f32> {
    crate::programs::record(stop, level, ready, |why| {
        let _ = failed.set(why);
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn capture(
    _stop: &AtomicBool,
    _level: &AtomicU32,
    _failed: &OnceLock<&'static str>,
    ready: std::sync::mpsc::Sender<Result<(), Error>>,
) -> Vec<f32> {
    let _ = ready.send(Err(Error::Unsupported));
    Vec::new()
}

#[cfg(windows)]
fn capture(
    stop: &AtomicBool,
    level: &AtomicU32,
    _failed: &OnceLock<&'static str>,
    ready: std::sync::mpsc::Sender<Result<(), Error>>,
) -> Vec<f32> {
    use std::ptr::{addr_of, addr_of_mut, null_mut};
    use windows_sys::Win32::Media::Audio::*;

    const RATE: u32 = crate::mel::SAMPLE_RATE as u32;
    const BUFS: usize = 4;
    const BUF_BYTES: usize = 3200; // 100 ms of 16-bit mono

    let fmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut h: HWAVEIN = null_mut();
    let hsz = std::mem::size_of::<WAVEHDR>() as u32;
    // SAFETY: plain winmm calls; the headers and buffers below are boxed so they stay put
    // until they are unprepared, and the device is closed before they are dropped.
    unsafe {
        let r = waveInOpen(&mut h, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL);
        if r != 0 {
            let _ = ready.send(Err(Error::Mic(if r == 2 {
                "no microphone found".into()
            } else {
                format!("could not open the microphone (winmm error {r})")
            })));
            return Vec::new();
        }
        let mut data: Vec<Box<[u8; BUF_BYTES]>> =
            (0..BUFS).map(|_| Box::new([0u8; BUF_BYTES])).collect();
        let mut hdrs: Box<[WAVEHDR; BUFS]> = Box::new([WAVEHDR::default(); BUFS]);
        for (i, d) in data.iter_mut().enumerate() {
            hdrs[i].lpData = d.as_mut_ptr();
            hdrs[i].dwBufferLength = BUF_BYTES as u32;
            waveInPrepareHeader(h, &mut hdrs[i], hsz);
            waveInAddBuffer(h, &mut hdrs[i], hsz);
        }
        if waveInStart(h) != 0 {
            for hd in hdrs.iter_mut() {
                waveInUnprepareHeader(h, hd, hsz);
            }
            waveInClose(h);
            let _ = ready.send(Err(Error::Mic("could not start the microphone".into())));
            return Vec::new();
        }
        let _ = ready.send(Ok(()));
        let mut out: Vec<f32> = Vec::with_capacity(RATE as usize * 30);
        let max = MAX_SECONDS * RATE as usize;
        let take = |hd: &WAVEHDR, d: &[u8; BUF_BYTES], out: &mut Vec<f32>| {
            let n = (addr_of!(hd.dwBytesRecorded).read_unaligned() as usize).min(BUF_BYTES);
            let mut peak = 0f32;
            for c in d[..n].as_chunks::<2>().0 {
                let v = i16::from_le_bytes(*c) as f32 / 32768.;
                peak = peak.max(v.abs());
                if out.len() < max {
                    out.push(v);
                }
            }
            level.store(peak.to_bits(), Ordering::Relaxed);
        };
        let mut next = 0;
        while !stop.load(Ordering::Relaxed) && out.len() < max {
            let hd = addr_of_mut!(hdrs[next]);
            let flags = addr_of!((*hd).dwFlags).read_unaligned();
            if flags & WHDR_DONE != 0 {
                take(&*hd, &data[next], &mut out);
                waveInAddBuffer(h, hd, hsz);
                next = (next + 1) % BUFS;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        // Reset returns every queued buffer as done, the partly filled one included.
        waveInReset(h);
        for k in 0..BUFS {
            let i = (next + k) % BUFS;
            let hd = addr_of_mut!(hdrs[i]);
            if addr_of!((*hd).dwFlags).read_unaligned() & WHDR_DONE != 0 {
                take(&*hd, &data[i], &mut out);
            }
            waveInUnprepareHeader(h, hd, hsz);
        }
        waveInClose(h);
        out
    }
}
