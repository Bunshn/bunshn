//! Plays speech on the default speaker through the Windows wave mapper (winmm `waveOut`), faster
//! or slower at the same pitch, and on Linux through the player the system has (`programs`). Other platforms report `Error::Unsupported`.

use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use crate::Error;

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
#[derive(Default)]
pub(crate) struct Control {
    stop: AtomicBool,
    speed: AtomicU32,
    paused: Mutex<bool>,
    changed: Condvar,
}

impl Control {
    pub(crate) fn new(speed: f32) -> Self {
        Self {
            speed: speed.to_bits().into(),
            ..Self::default()
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn paused(&self) -> bool {
        *self.paused.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sleep until it goes on, or stops.
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn wait(&self) {
        let paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        let waits = |paused: &mut bool| *paused && !self.stopped();
        drop(self.changed.wait_while(paused, waits));
    }

    pub(crate) fn pause(&self, pause: bool) {
        *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = pause;
        self.changed.notify_all();
    }

    pub(crate) fn stop(&self) {
        // With the lock held, a thread that is about to wait does not miss it.
        let _paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        self.stop.store(true, Ordering::Relaxed);
        self.changed.notify_all();
    }
}

/// Speech that is being played. It stops when this is dropped.
pub struct Playing(Arc<Control>);

impl Playing {
    /// Play mono `pcm`. `ended` is called on another thread when all of it was heard, or the
    /// speaker failed, and not when it was stopped.
    pub fn start(
        rate: u32,
        pcm: Vec<i16>,
        speed: f32,
        ended: impl FnOnce(Result<(), Error>) + Send + 'static,
    ) -> Result<Self, Error> {
        let control = Arc::new(Control::new(speed));
        let c = control.clone();
        std::thread::Builder::new()
            .name("bunshn-speaker".into())
            .spawn(move || {
                let r = play(rate, &mut Stretch::new(pcm), &c);
                if !c.stopped() {
                    ended(r);
                }
            })?;
        Ok(Self(control))
    }

    pub fn pause(&self, pause: bool) {
        self.0.pause(pause);
    }

    /// From the next tenth of a second on.
    pub fn speed(&self, speed: f32) {
        self.0.speed.store(speed.to_bits(), Ordering::Relaxed);
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Samples made at a time: 15 ms of the voice's 24 kHz, a few waves of the deepest one.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const HOP: usize = 360;
/// How far around the right place the best fitting wave is looked for.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const SEEK: isize = 240;

/// Speech at another speed and the same pitch: pieces of it overlap, each taken from where it
/// continues the wave of the last one best (WSOLA). At speed 1 it is the speech itself.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) struct Stretch {
    pcm: Vec<i16>,
    /// Where the next piece belongs.
    at: f64,
    /// Where the last piece would go on.
    next: isize,
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
impl Stretch {
    pub(crate) fn new(pcm: Vec<i16>) -> Self {
        Self {
            pcm,
            at: 0.,
            next: 0,
        }
    }

    fn sample(&self, i: isize) -> f32 {
        let i = usize::try_from(i).ok();
        i.and_then(|i| self.pcm.get(i)).map_or(0., |s| *s as f32)
    }

    /// The next `HOP` samples; none at the end.
    fn hop(&mut self, speed: f32, out: &mut Vec<i16>) -> bool {
        if self.at as usize >= self.pcm.len() {
            return false;
        }
        let at = self.at as isize;
        // How well a piece from `i` on continues the last one. Every third sample is enough.
        let fit = |i: isize| {
            let (mut same, mut power) = (0f32, 1f32);
            for k in (0..HOP as isize).step_by(3) {
                let s = self.sample(i + k);
                same += s * self.sample(self.next + k);
                power += s * s;
            }
            same / power.sqrt()
        };
        let from = if at == self.next {
            at
        } else {
            let around = (at - SEEK..=at + SEEK).map(|i| (fit(i), i));
            around
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(at, |b| b.1)
        };
        for k in 0..HOP {
            let up = 0.5 - 0.5 * (std::f32::consts::PI * k as f32 / HOP as f32).cos();
            let k = k as isize;
            let s = self.sample(self.next + k) * (1. - up) + self.sample(from + k) * up;
            out.push(s as i16);
        }
        self.next = from + HOP as isize;
        self.at += HOP as f64 * f64::from(speed.clamp(0.5, 3.));
        true
    }

    /// About 60 ms; empty at the end.
    pub(crate) fn fill(&mut self, c: &Control) -> Vec<i16> {
        let mut out = Vec::with_capacity(4 * HOP);
        let speed = f32::from_bits(c.speed.load(Ordering::Relaxed));
        while out.len() < 4 * HOP && self.hop(speed, &mut out) {}
        out
    }
}

#[cfg(target_os = "linux")]
impl Stretch {
    pub(crate) fn place(&self) -> (f64, isize) {
        (self.at, self.next)
    }

    pub(crate) fn go(&mut self, (at, next): (f64, isize)) {
        (self.at, self.next) = (at, next);
    }

    /// Back by `samples` that were made and not heard.
    pub(crate) fn back(&mut self, samples: f64, c: &Control) {
        let speed = f32::from_bits(c.speed.load(Ordering::Relaxed)).clamp(0.5, 3.);
        let at = (self.at - samples * f64::from(speed)).max(0.);
        self.go((at, at as isize));
    }
}

/// Why this computer cannot play, as far as it shows before it is tried.
pub fn missing() -> Option<Error> {
    #[cfg(target_os = "linux")]
    if crate::programs::no_player() {
        return Some(Error::NoPlayer);
    }
    None
}

#[cfg(target_os = "linux")]
use crate::programs::play;

#[cfg(not(any(windows, target_os = "linux")))]
fn play(_rate: u32, _pcm: &mut Stretch, _c: &Control) -> Result<(), Error> {
    Err(Error::Unsupported)
}

#[cfg(windows)]
fn play(rate: u32, pcm: &mut Stretch, c: &Control) -> Result<(), Error> {
    use std::ptr::{addr_of, null_mut};
    use windows_sys::Win32::Media::Audio::*;

    const BUFS: usize = 4;
    let fmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let hsz = std::mem::size_of::<WAVEHDR>() as u32;
    let mut h: HWAVEOUT = null_mut();
    // SAFETY: plain winmm calls. The headers are boxed and a buffer is only replaced once the
    // device is done with it; after the reset it is done with all of them, and it is closed
    // before they are dropped.
    unsafe {
        match waveOutOpen(&mut h, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) {
            0 => {}
            2 => return Err(Error::Speaker("no speaker found".into())),
            r => {
                let why = format!("could not open the speaker (winmm error {r})");
                return Err(Error::Speaker(why));
            }
        }
        let mut data: [Vec<i16>; BUFS] = Default::default();
        let mut hdrs: Box<[WAVEHDR; BUFS]> = Box::new([WAVEHDR::default(); BUFS]);
        let mut result = Ok(());
        let mut paused = false;
        // Buffers that are with the device, and the oldest of them.
        let (mut out, mut oldest, mut over) = (0, 0, false);
        while !c.stopped() {
            if c.paused() != paused {
                paused = !paused;
                match paused {
                    true => waveOutPause(h),
                    false => waveOutRestart(h),
                };
            }
            if paused {
                c.wait();
                continue;
            }
            let done = |hd: &WAVEHDR| addr_of!(hd.dwFlags).read_unaligned() & WHDR_DONE != 0;
            if out > 0 && done(&hdrs[oldest]) {
                waveOutUnprepareHeader(h, &mut hdrs[oldest], hsz);
                oldest = (oldest + 1) % BUFS;
                out -= 1;
            } else if out < BUFS && !over {
                let i = (oldest + out) % BUFS;
                data[i] = pcm.fill(c);
                if data[i].is_empty() {
                    over = true;
                    continue;
                }
                hdrs[i] = WAVEHDR {
                    lpData: data[i].as_mut_ptr().cast(),
                    dwBufferLength: data[i].len() as u32 * 2,
                    ..Default::default()
                };
                let mut r = waveOutPrepareHeader(h, &mut hdrs[i], hsz);
                if r == 0 {
                    r = waveOutWrite(h, &mut hdrs[i], hsz);
                }
                if r != 0 {
                    result = Err(Error::Speaker(format!(
                        "the speaker stopped (winmm error {r})"
                    )));
                    break;
                }
                out += 1;
            } else if out == 0 {
                break;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        waveOutReset(h);
        for hd in hdrs.iter_mut() {
            waveOutUnprepareHeader(h, hd, hsz);
        }
        waveOutClose(h);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::{HOP, Stretch};

    fn tone(hz: f32) -> Vec<i16> {
        let at = |i| (std::f32::consts::TAU * hz * i as f32 / 24_000.).sin() * 10_000.;
        (0..24_000).map(|i| at(i) as i16).collect()
    }

    fn stretched(pcm: &[i16], speed: f32) -> Vec<i16> {
        let (mut s, mut out) = (Stretch::new(pcm.to_vec()), Vec::new());
        while s.hop(speed, &mut out) {}
        out
    }

    #[test]
    fn as_it_is_at_speed_one() {
        let pcm = tone(150.);
        let out = stretched(&pcm, 1.);
        assert!(pcm.iter().zip(&out).all(|(a, b)| (a - b).abs() <= 1));
        assert!(stretched(&[], 1.).is_empty());
    }

    #[test]
    fn faster_and_slower_at_the_same_pitch() {
        let waves = |pcm: &[i16]| pcm.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count() as f32;
        for speed in [0.8, 1.5, 2.] {
            let out = stretched(&tone(150.), speed);
            let long = 24_000. / speed;
            assert!((out.len() as f32 - long).abs() <= HOP as f32, "{speed}");
            let hz = waves(&out) * 24_000. / out.len() as f32;
            assert!((hz - 150.).abs() < 5., "{speed}: {hz}");
            // No clicks: the wave has no step that the tone has not.
            let step = out.windows(2).map(|w| w[0].abs_diff(w[1])).max();
            assert!(step.unwrap() < 600, "{speed}: {step:?}");
        }
    }
}
