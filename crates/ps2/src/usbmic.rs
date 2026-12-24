//! SingStar's microphones: the USB adapter both plug into, as the console
//! sees it (a USB audio class device, its descriptors and requests from
//! the adapter's documented ones).
//!
//! The adapter streams 16-bit PCM on its isochronous endpoint 0x81, a
//! millisecond of samples each frame, at the rate the game sets (8,000 to
//! 48,000 Hz): mono on alternate setting 1, stereo on 2 (left the first
//! player's microphone, right the second's). The samples come from the
//! host (`push`, resampled to the game's rate) or a generated tone.

use std::collections::VecDeque;

use crate::usb::Reply;

/// Sampling rates the adapter offers.
const RATES: [u32; 5] = [8_000, 11_025, 22_050, 44_100, 48_000];

/// The volume control's range and step (1/256 dB), as the adapter reports.
const VOLUME_MIN: i16 = -0x7FFF;
const VOLUME_MAX: i16 = 0x0800;
const VOLUME_RES: i16 = 0x0088;

/// The feature unit's id, and the streaming endpoint's address.
const FEATURE_UNIT: u8 = 2;
const ENDPOINT: u8 = 0x81;

/// The host's samples kept at most (a tenth of a second): older ones are
/// dropped, so the microphones stay at most this late.
const QUEUE_SECONDS_DIVISOR: usize = 10;

fn device_descriptor() -> Vec<u8> {
    vec![
        18, 1, 0x10, 0x01, // USB 1.1
        0, 0, 0, 8, // class from the interfaces, endpoint 0 of 8 bytes
        0x15, 0x14, 0x00, 0x00, // Nam Tai's adapter
        0x01, 0x00, 1, 2, 0, 1, // release, strings, one configuration
    ]
}

/// A streaming alternate setting: its interface, format and endpoint
/// descriptors (`channels` of 16-bit samples, packets of `size` bytes).
fn streaming(alternate: u8, channels: u8, size: u16) -> Vec<u8> {
    let mut d = vec![9, 4, 1, alternate, 1, 1, 2, 0, 0];
    // General: from the output terminal (3), a frame of delay, PCM.
    d.extend_from_slice(&[7, 0x24, 1, 3, 1, 1, 0]);
    // Format type I: channels, two bytes a sample of 16 bits, the rates.
    d.extend_from_slice(&[
        8 + 3 * RATES.len() as u8,
        0x24,
        2,
        1,
        channels,
        2,
        16,
        RATES.len() as u8,
    ]);
    for r in RATES {
        d.extend_from_slice(&r.to_le_bytes()[..3]);
    }
    // Isochronous, asynchronous, IN, every frame.
    let [lo, hi] = size.to_le_bytes();
    d.extend_from_slice(&[9, 5, ENDPOINT, 0x05, lo, hi, 1, 0, 0]);
    // Its sampling frequency control.
    d.extend_from_slice(&[7, 0x25, 1, 1, 0, 0, 0]);
    d
}

fn configuration_descriptor() -> Vec<u8> {
    // Audio control: the header, the microphones' input terminal (two
    // channels, left and right), the feature unit (mute, volume), the
    // output terminal to USB streaming.
    let control: [&[u8]; 4] = [
        &[9, 0x24, 1, 0x00, 0x01, 0, 0, 1, 1],
        &[12, 0x24, 2, 1, 0x01, 0x02, 0, 2, 0x03, 0x00, 0, 0],
        &[10, 0x24, 6, FEATURE_UNIT, 1, 1, 0x03, 0x00, 0x00, 0],
        &[9, 0x24, 3, 3, 0x01, 0x01, 0, FEATURE_UNIT, 0],
    ];
    let control_len: usize = control.iter().map(|c| c.len()).sum::<usize>();
    let mut d = vec![9, 2, 0, 0, 2, 1, 0, 0x80, 45];
    d.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0, 0]);
    for (k, c) in control.iter().enumerate() {
        let start = d.len();
        d.extend_from_slice(c);
        if k == 0 {
            d[start + 5..start + 7].copy_from_slice(&(control_len as u16).to_le_bytes());
        }
    }
    // Streaming: no bandwidth, mono, stereo.
    d.extend_from_slice(&[9, 4, 1, 0, 0, 1, 2, 0, 0]);
    d.extend(streaming(1, 1, 100));
    d.extend(streaming(2, 2, 200));
    let total = d.len() as u16;
    d[2..4].copy_from_slice(&total.to_le_bytes());
    d
}

fn string_descriptor(index: u8) -> Option<Vec<u8>> {
    let text = match index {
        0 => return Some(vec![4, 3, 0x09, 0x04]),
        1 => "Nam Tai E&E Products Ltd.",
        2 => "USBMIC",
        _ => return None,
    };
    let mut d = vec![0, 3];
    for u in text.encode_utf16() {
        d.extend_from_slice(&u.to_le_bytes());
    }
    d[0] = d.len() as u8;
    Some(d)
}

/// A control transfer under way: its setup, the data to send (IN), or
/// received so far (OUT).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Control {
    setup: [u8; 8],
    data: Vec<u8>,
    sent: usize,
    stalled: bool,
}

impl Control {
    fn request_type(&self) -> u8 {
        self.setup[0]
    }
    fn request(&self) -> u8 {
        self.setup[1]
    }
    fn value(&self) -> u16 {
        u16::from_le_bytes([self.setup[2], self.setup[3]])
    }
    fn index(&self) -> u16 {
        u16::from_le_bytes([self.setup[4], self.setup[5]])
    }
    fn length(&self) -> usize {
        usize::from(u16::from_le_bytes([self.setup[6], self.setup[7]]))
    }
    fn device_to_host(&self) -> bool {
        self.request_type() & 0x80 != 0
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Microphones {
    address: u8,
    configuration: u8,
    /// The streaming interface's alternate setting (0 none, 1 mono, 2
    /// stereo).
    alternate: u8,
    /// The game's sampling rate.
    rate: u32,
    mute: bool,
    volume: [i16; 2],
    control: Control,
    /// Thousandths of a sample owed to the next frame.
    owed: u32,
    /// The host's samples (left, right) at `host_rate`, and how far into
    /// the first the next one to send is: saved apart (`host_side`, format
    /// 13), after the USB ports.
    #[serde(skip)]
    queue: VecDeque<[i16; 2]>,
    #[serde(skip)]
    host_rate: u32,
    #[serde(skip)]
    at: f64,
    /// A generated tone (Hz) instead of the host's samples, and its phase.
    #[serde(skip)]
    pub tone: Option<f32>,
    #[serde(skip)]
    phase: f64,
    /// Diagnostics: the SETUP packets received, the first 256.
    #[serde(skip)]
    pub requests: Vec<[u8; 8]>,
}

impl Default for Microphones {
    fn default() -> Self {
        Self {
            address: 0,
            configuration: 0,
            alternate: 0,
            rate: 48_000,
            mute: false,
            volume: [0; 2],
            control: Control::default(),
            owed: 0,
            queue: VecDeque::new(),
            host_rate: 48_000,
            at: 0.0,
            tone: None,
            phase: 0.0,
            requests: Vec::new(),
        }
    }
}

/// The host's samples not given to the game yet, their rate, and how far
/// into the first the next one is (`Microphones::host_side`).
pub type HostSide = (Vec<[i16; 2]>, u32, f64);

impl Microphones {
    pub fn address(&self) -> u8 {
        self.address
    }

    /// What the host gave and the game did not take yet: for save states
    /// (netplay's members all go on with the same samples).
    pub fn host_side(&self) -> HostSide {
        (self.queue.iter().copied().collect(), self.host_rate, self.at)
    }

    pub fn set_host_side(&mut self, (queue, rate, at): HostSide) {
        self.queue = queue.into();
        self.host_rate = rate;
        self.at = at;
    }

    /// A bus reset: the default address, unconfigured.
    pub fn reset(&mut self) {
        self.address = 0;
        self.configuration = 0;
        self.alternate = 0;
        self.control = Control::default();
    }

    /// Queues the host's samples (left, right) taken at `rate`.
    pub fn push(&mut self, samples: &[[i16; 2]], rate: u32) {
        if rate != self.host_rate {
            self.queue.clear();
            self.at = 0.0;
            self.host_rate = rate.max(1);
        }
        self.queue.extend(samples);
        let keep = (self.host_rate as usize / QUEUE_SECONDS_DIVISOR).max(1);
        if self.queue.len() > keep {
            let drop = self.queue.len() - keep;
            self.queue.drain(..drop);
        }
    }

    /// A SETUP packet: the transfer's data prepared (IN), or what it
    /// needs to receive (OUT); requests applied now if they carry no data
    /// (an address once the status stage is done).
    pub fn setup(&mut self, setup: [u8; 8]) -> Reply {
        if self.requests.len() < 256 {
            self.requests.push(setup);
        }
        self.control = Control {
            setup,
            ..Control::default()
        };
        let c = &self.control;
        if c.device_to_host() {
            match self.answer() {
                Some(mut data) => {
                    data.truncate(self.control.length());
                    self.control.data = data;
                }
                None => self.control.stalled = true,
            }
        } else if c.length() == 0 {
            self.control.stalled = !self.apply(&[]);
        }
        Reply::Data(0)
    }

    /// An IN transaction on endpoint 0 (the data, or an OUT request's
    /// status stage).
    pub fn input(&mut self, endpoint: u8, buf: &mut [u8]) -> Reply {
        if endpoint != 0 || self.control.stalled {
            return Reply::Stall;
        }
        if !self.control.device_to_host() {
            // Status: the request's done; its address taken now.
            if self.control.request_type() == 0 && self.control.request() == 5 {
                self.address = (self.control.value() & 0x7F) as u8;
            }
            return Reply::Data(0);
        }
        let c = &mut self.control;
        let n = buf.len().min(c.data.len() - c.sent);
        buf[..n].copy_from_slice(&c.data[c.sent..c.sent + n]);
        c.sent += n;
        Reply::Data(n)
    }

    /// An OUT transaction on endpoint 0 (an OUT request's data, applied
    /// once all of it is in, or an IN request's status stage).
    pub fn output(&mut self, endpoint: u8, data: &[u8]) -> Reply {
        if endpoint != 0 || self.control.stalled {
            return Reply::Stall;
        }
        if self.control.device_to_host() {
            return Reply::Data(data.len());
        }
        self.control.data.extend_from_slice(data);
        if self.control.data.len() >= self.control.length() && !self.control.data.is_empty() {
            let received = std::mem::take(&mut self.control.data);
            if !self.apply(&received) {
                self.control.stalled = true;
                return Reply::Stall;
            }
        }
        Reply::Data(data.len())
    }

    /// The answer to a device-to-host request, `None` to stall.
    fn answer(&self) -> Option<Vec<u8>> {
        let c = &self.control;
        let [selector, channel] = [(c.value() >> 8) as u8, c.value() as u8];
        match (c.request_type(), c.request()) {
            // GET_STATUS (device, interface, endpoint).
            (0x80..=0x82, 0) => Some(vec![0, 0]),
            (0x80, 6) => match selector {
                1 => Some(device_descriptor()),
                2 => Some(configuration_descriptor()),
                3 => string_descriptor(channel),
                _ => None,
            },
            (0x80, 8) => Some(vec![self.configuration]),
            (0x81, 10) => Some(vec![if c.index() == 1 { self.alternate } else { 0 }]),
            // The feature unit's GET_CUR, MIN, MAX, RES.
            (0xA1, request @ 0x81..=0x84) if (c.index() >> 8) as u8 == FEATURE_UNIT => match (selector, request) {
                (1, 0x81) => Some(vec![u8::from(self.mute)]),
                (2, r) => {
                    let v = match r {
                        0x81 => self.volume[usize::from(channel.saturating_sub(1)).min(1)],
                        0x82 => VOLUME_MIN,
                        0x83 => VOLUME_MAX,
                        _ => VOLUME_RES,
                    };
                    Some(v.to_le_bytes().to_vec())
                }
                // Automatic gain: off.
                (7, 0x81) => Some(vec![0]),
                _ => None,
            },
            // The endpoint's sampling frequency.
            (0xA2, 0x81) if selector == 1 && c.index() as u8 == ENDPOINT => Some(self.rate.to_le_bytes()[..3].to_vec()),
            _ => None,
        }
    }

    /// Applies a host-to-device request with its data; false to stall.
    fn apply(&mut self, data: &[u8]) -> bool {
        let c = &self.control;
        let [selector, channel] = [(c.value() >> 8) as u8, c.value() as u8];
        match (c.request_type(), c.request()) {
            // CLEAR_FEATURE, SET_FEATURE (remote wake-up, halts): nothing
            // to keep.
            (0x00..=0x02, 1 | 3) => true,
            // SET_ADDRESS: taken at the status stage.
            (0x00, 5) => true,
            (0x00, 9) => {
                self.configuration = c.value() as u8;
                self.alternate = 0;
                true
            }
            (0x01, 11) => {
                if c.index() == 1 {
                    self.alternate = c.value().min(2) as u8;
                }
                true
            }
            // The feature unit's SET_CUR.
            (0x21, 0x01) if (c.index() >> 8) as u8 == FEATURE_UNIT => match selector {
                1 => {
                    self.mute = data.first().is_some_and(|&m| m != 0);
                    true
                }
                2 if data.len() >= 2 => {
                    let v = i16::from_le_bytes([data[0], data[1]]);
                    match channel {
                        0 => self.volume = [v; 2],
                        k => self.volume[usize::from(k - 1).min(1)] = v,
                    }
                    true
                }
                7 => true,
                _ => false,
            },
            // The endpoint's sampling frequency.
            (0x22, 0x01) if selector == 1 && c.index() as u8 == ENDPOINT && data.len() >= 3 => {
                self.rate = u32::from_le_bytes([data[0], data[1], data[2], 0]).clamp(8_000, 48_000);
                true
            }
            _ => false,
        }
    }

    /// An isochronous IN packet on the streaming endpoint: a millisecond
    /// of samples (fewer if `buf` is short); the bytes written.
    pub fn stream(&mut self, endpoint: u8, buf: &mut [u8]) -> usize {
        let channels = usize::from(self.alternate);
        if endpoint != 1 || self.configuration == 0 || channels == 0 {
            return 0;
        }
        let owed = self.rate + self.owed;
        let count = (owed / 1000) as usize;
        self.owed = owed % 1000;
        let mut n = 0;
        for _ in 0..count {
            let [left, right] = self.next_sample();
            let sample = if channels == 1 {
                [((i32::from(left) + i32::from(right)) / 2) as i16, 0]
            } else {
                [left, right]
            };
            for &s in &sample[..channels] {
                let s = if self.mute { 0 } else { s };
                if let Some(out) = buf.get_mut(n..n + 2) {
                    out.copy_from_slice(&s.to_le_bytes());
                    n += 2;
                }
            }
        }
        n
    }

    /// The next sample at the game's rate: the tone, or the host's
    /// samples interpolated (silence when there are none).
    fn next_sample(&mut self) -> [i16; 2] {
        if let Some(hz) = self.tone {
            let v = (self.phase * std::f64::consts::TAU).sin() * 8_000.0;
            self.phase = (self.phase + f64::from(hz) / f64::from(self.rate)).fract();
            return [v as i16; 2];
        }
        let (Some(&a), Some(&b)) = (self.queue.front(), self.queue.get(1)) else {
            return [0; 2];
        };
        let f = self.at;
        let mix = |a: i16, b: i16| (f64::from(a) + (f64::from(b) - f64::from(a)) * f) as i16;
        let sample = [mix(a[0], b[0]), mix(a[1], b[1])];
        self.at += f64::from(self.host_rate) / f64::from(self.rate);
        let whole = self.at as usize;
        self.at -= whole as f64;
        self.queue.drain(..whole.min(self.queue.len()));
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(m: &mut Microphones, setup: [u8; 8], len: usize) -> Vec<u8> {
        m.setup(setup);
        let mut buf = vec![0; len];
        let Reply::Data(n) = m.input(0, &mut buf) else {
            panic!("stalled")
        };
        buf.truncate(n);
        m.output(0, &[]);
        buf
    }

    #[test]
    fn descriptors_add_up() {
        let mut m = Microphones::default();
        let device = request(&mut m, [0x80, 6, 0, 1, 0, 0, 18, 0], 64);
        assert_eq!(&device[8..12], &[0x15, 0x14, 0, 0]);
        let config = configuration_descriptor();
        assert_eq!(usize::from(u16::from_le_bytes([config[2], config[3]])), config.len());
        // Each descriptor's length leads to the next, to the end.
        let mut at = 0;
        while at < config.len() {
            assert_ne!(config[at], 0);
            at += usize::from(config[at]);
        }
        assert_eq!(at, config.len());
        // Asked for 9 bytes, 9 bytes.
        assert_eq!(request(&mut m, [0x80, 6, 0, 2, 0, 0, 9, 0], 64).len(), 9);
    }

    #[test]
    fn an_address_after_the_status_stage() {
        let mut m = Microphones::default();
        m.setup([0, 5, 7, 0, 0, 0, 0, 0]);
        assert_eq!(m.address(), 0);
        assert!(matches!(m.input(0, &mut []), Reply::Data(0)));
        assert_eq!(m.address(), 7);
    }

    #[test]
    fn a_millisecond_of_stereo_at_the_set_rate() {
        let mut m = Microphones::default();
        request(&mut m, [0, 9, 1, 0, 0, 0, 0, 0], 0);
        request(&mut m, [1, 11, 2, 0, 1, 0, 0, 0], 0);
        m.setup([0x22, 1, 0, 1, 0x81, 0, 3, 0]);
        m.output(0, &22_050u32.to_le_bytes()[..3]);
        m.input(0, &mut []);
        let rate = request(&mut m, [0xA2, 0x81, 0, 1, 0x81, 0, 3, 0], 3);
        assert_eq!(rate, vec![0x22, 0x56, 0]);
        m.push(&vec![[1000, -1000]; 2000], 48_000);
        let mut buf = [0u8; 200];
        // 22.05 samples a millisecond: 22, then 23 every twentieth.
        let sizes: Vec<usize> = (0..20).map(|_| m.stream(1, &mut buf)).collect();
        assert_eq!(sizes.iter().sum::<usize>(), 441 * 4);
        assert_eq!(&buf[..4], &[0xE8, 0x03, 0x18, 0xFC]);
    }

    #[test]
    fn unknown_requests_stall() {
        let mut m = Microphones::default();
        m.setup([0xC0, 0x42, 0, 0, 0, 0, 4, 0]);
        assert!(matches!(m.input(0, &mut [0; 4]), Reply::Stall));
    }
}
