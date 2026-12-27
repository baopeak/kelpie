//! H.264 with Media Foundation, or H.265 from a hardware encoder for a phone that decodes it. The hardware encoder of the adapter the picture is on is tried first (an asynchronous MFT fed D3D11 NV12
//! surfaces through a DXGI device manager); the inbox software encoder (synchronous, CPU NV12) is the fallback, never openh264.
//!
//! Settings, from the H.264 encoder's documentation: output type before input type; CBR with a buffer of about two frames; no B-frames;
//! a long GOP with a keyframe only when asked (`CODECAPI_AVEncVideoForceKeyFrame`, which certified hardware encoders must support);
//! `CODECAPI_AVLowLatencyMode` (optional for hardware: it may be ignored, which the spike measures); one reference frame where offered.
//! The bitrate changes live (`CODECAPI_AVEncCommonMeanBitRate`); a new size makes a new encoder. Every setting is read back after it is set:
//! one the encoder refused, or took and did not keep, is recorded in `refused` (with what it reads back), and the stream says which encoder it
//! uses and what it refused. Low latency, as the research list has it: `AVLowLatencyMode`, CBR, the mean bitrate, a buffer of two frames, a GOP
//! of an hour (keyframes only when asked), no B-frames, one reference, `QualityVsSpeed` towards speed, `MF_LOW_LATENCY` on the transform; the
//! hardware encoder is fed only on `METransformNeedInput`. Each output's quantizer (`MFSampleExtension_VideoEncodeQP`, set by the encoder) is
//! read for the top-off, and the delay to the first output and the frames held inside the encoder are counted for the stats.

use std::mem::ManuallyDrop;

use windows::core::{Interface, Result, GUID, PWSTR};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

use super::convert::Frame;
use super::d3d::Device;

const MF_VERSION_LITE: u32 = 0x0002_0070;

/// Media Foundation, once for the helper's life (the process ending releases it).
pub fn startup() -> Result<()> {
    static STARTED: std::sync::OnceLock<std::result::Result<(), windows::core::HRESULT>> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION_LITE, MFSTARTUP_LITE) }.map_err(|e| e.code())).map_err(windows::core::Error::from)
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub key: bool,
    /// The input's time, in 100 ns units, as it was given.
    pub time: i64,
    /// The quantizer the encoder says it used (its default QP field), when it says.
    pub qp: Option<u32>,
}

pub struct Encoder {
    mft: IMFTransform,
    activate: IMFActivate,
    codec: Option<ICodecAPI>,
    events: Option<IMFMediaEventGenerator>,
    _manager: Option<IMFDXGIDeviceManager>,
    in_id: u32,
    out_id: u32,
    need_input: u32,
    provides_samples: bool,
    out_size: u32,
    staging: Option<ID3D11Texture2D>,
    /// Output the hardware encoder finished while it was being fed: `poll` returns it, never drops it.
    pending: Vec<Encoded>,
    pub hardware: bool,
    /// It makes H.265 (else H.264).
    pub hevc: bool,
    pub name: String,
    pub w: u32,
    pub h: u32,
    fps: u32,
    pub sequence_header: Option<Vec<u8>>,
    /// Settings this encoder would not take, or took and did not keep (`name (reads N)`).
    pub refused: Vec<String>,
    /// Frames given to the encoder and frames it gave back: the difference is what it holds.
    submitted: u64,
    delivered: u64,
    first_in: Option<std::time::Instant>,
    /// From the first frame given to the first frame back, ms.
    pub first_output_ms: Option<f64>,
    /// The software encoder said it needs more input with a frame inside it (it holds one until the next comes).
    starved: bool,
}

// The MFT is used from the stream's thread only.
unsafe impl Send for Encoder {}

fn video_type(subtype: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps.max(1)) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

/// The encoders on offer, best first (hardware: those of `luid`'s adapter first).
fn candidates(hardware: bool, hevc: bool, luid: Option<(u32, i32)>) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: if hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 } };
    let flags = if hardware { MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER } else { MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe { MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut count)? };
    let mut all = Vec::new();
    for i in 0..count as usize {
        if let Some(a) = unsafe { (*list.add(i)).take() } {
            all.push(a);
        }
    }
    if !list.is_null() {
        unsafe { CoTaskMemFree(Some(list as *const _)) };
    }
    if let Some((low, high)) = luid {
        // MFT_ENUM_ADAPTER_LUID is the adapter's LUID as a UINT64.
        let want = (u64::from(high as u32) << 32) | u64::from(low);
        all.sort_by_key(|a| unsafe { a.GetUINT64(&MFT_ENUM_ADAPTER_LUID) }.ok() != Some(want));
    }
    Ok(all)
}

/// Whether this computer has a hardware H.265 encoder.
pub fn has_hevc() -> bool {
    candidates(true, true, None).is_ok_and(|c| !c.is_empty())
}

fn friendly_name(a: &IMFActivate) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_err() || p.is_null() {
            return "video encoder".into();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

impl Encoder {
    /// The hardware encoder if `hardware` and one works, else the software one. `hevc`: a hardware H.265 encoder first, if one works.
    pub fn open(d: &Device, w: u32, h: u32, fps: u32, kbps: u32, hardware: bool, hevc: bool) -> Result<Encoder> {
        let luid = unsafe { d.adapter.GetDesc1() }.ok().map(|desc| (desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart));
        let mut last = windows::core::Error::new(windows::Win32::Foundation::E_FAIL, if hardware { "no hardware H.264 encoder works here" } else { "no software H.264 encoder works here" });
        if hardware && hevc {
            for a in candidates(true, true, luid).unwrap_or_default() {
                if let Ok(e) = Encoder::with(d, a, w, h, fps, kbps, true, true) {
                    return Ok(e);
                }
            }
        }
        for a in candidates(hardware, false, luid)? {
            match Encoder::with(d, a, w, h, fps, kbps, hardware, false) {
                Ok(e) => return Ok(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    #[allow(clippy::too_many_arguments)]
    fn with(d: &Device, activate: IMFActivate, w: u32, h: u32, fps: u32, kbps: u32, hardware: bool, hevc: bool) -> Result<Encoder> {
        let name = friendly_name(&activate);
        let mft: IMFTransform = unsafe { activate.ActivateObject()? };
        let mut manager = None;
        if hardware {
            unsafe {
                let attrs = mft.GetAttributes()?;
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                let mut token = 0u32;
                let mut m = None;
                MFCreateDXGIDeviceManager(&mut token, &mut m)?;
                let m: IMFDXGIDeviceManager = m.ok_or_else(windows::core::Error::empty)?;
                m.ResetDevice(&d.device, token)?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)?;
                manager = Some(m);
            }
        }
        let (mut ins, mut outs) = ([0u32], [0u32]);
        let (in_id, out_id) = match unsafe { mft.GetStreamIDs(&mut ins, &mut outs) } {
            Ok(()) => (ins[0], outs[0]),
            Err(_) => (0, 0),
        };
        let codec = mft.cast::<ICodecAPI>().ok();
        let mut me = Encoder {
            mft,
            activate,
            codec,
            events: None,
            _manager: manager,
            in_id,
            out_id,
            need_input: 0,
            provides_samples: false,
            out_size: 0,
            staging: None,
            pending: Vec::new(),
            hardware,
            hevc,
            name,
            w,
            h,
            fps,
            sequence_header: None,
            refused: Vec::new(),
            submitted: 0,
            delivered: 0,
            first_in: None,
            first_output_ms: None,
            starved: false,
        };
        // What must be set before the output type.
        me.set_flag("low latency", &CODECAPI_AVLowLatencyMode, true);
        me.set("B-frames", &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
        me.set("CBR", &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
        me.set("bitrate", &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(kbps * 1000));
        me.set("buffer", &CODECAPI_AVEncCommonBufferSize, VARIANT::from(kbps * 1000 / 8 * 2 / fps.max(1)));
        me.set("GOP", &CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps.max(1) * 3600));
        me.set("one reference", &CODECAPI_AVEncVideoMaxNumRefFrame, VARIANT::from(1u32));
        // Towards speed (0 is the fastest, 100 the best quality): optional for hardware, which may refuse it.
        me.set("speed", &CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(20u32));
        unsafe {
            let out = video_type(if hevc { &MFVideoFormat_HEVC } else { &MFVideoFormat_H264 }, w, h, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, if hevc { eAVEncH265VProfile_Main_420_8.0 } else { eAVEncH264VProfile_Main.0 } as u32)?;
            me.mft.SetOutputType(me.out_id, &out, 0)?;
            let input = video_type(&MFVideoFormat_NV12, w, h, fps)?;
            me.mft.SetInputType(me.in_id, &input, 0)?;
            if let Ok(t) = me.mft.GetOutputCurrentType(me.out_id) {
                me.sequence_header = blob(&t, &MF_MT_MPEG_SEQUENCE_HEADER);
            }
            let info = me.mft.GetOutputStreamInfo(me.out_id)?;
            me.provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
            me.out_size = info.cbSize.max(w * h);
            me.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            me.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        if hardware {
            me.events = Some(me.mft.cast::<IMFMediaEventGenerator>()?);
        }
        Ok(me)
    }

    /// Sets a number and reads it back: refused, or not kept, is recorded.
    fn set(&mut self, what: &'static str, key: &GUID, value: VARIANT) {
        self.set_checked(what, key, value, false);
    }

    /// Sets a switch (`VT_BOOL`, which an encoder may read back as 1 or -1) and reads it back.
    fn set_flag(&mut self, what: &'static str, key: &GUID, on: bool) {
        self.set_checked(what, key, VARIANT::from(on), true);
    }

    fn set_checked(&mut self, what: &'static str, key: &GUID, value: VARIANT, flag: bool) {
        let Some(c) = &self.codec else {
            self.refused.push(what.to_string());
            return;
        };
        if unsafe { c.SetValue(key, &value) }.is_err() {
            self.refused.push(what.to_string());
            return;
        }
        // An encoder that cannot say what it holds is taken at its word.
        let (Ok(back), Ok(want)) = (unsafe { c.GetValue(key) }, i64::try_from(&value)) else { return };
        let Ok(got) = i64::try_from(&back) else { return };
        if !kept(want, got, flag) {
            self.refused.push(format!("{what} (reads {got})"));
        }
    }

    /// What the encoder holds now: frames given and not yet given back.
    pub fn held(&self) -> u64 {
        self.submitted.saturating_sub(self.delivered)
    }

    /// Whether the encoder asks for another frame now (`pace::Pacer::due_in`): the hardware encoder's `METransformNeedInput` not yet answered,
    /// or the software one having said it needs more input while it holds a frame. One that does not honour low latency gives a frame back only
    /// once the next is in, and asks for it; this is how it is fed at the rate instead of waiting for the frame to be given up on.
    pub fn asks_for_input(&self) -> bool {
        if self.hardware {
            self.need_input > 0
        } else {
            self.starved && self.held() > 0
        }
    }

    pub fn set_bitrate(&mut self, kbps: u32) {
        let fps = self.fps.max(1);
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(kbps * 1000));
                let _ = c.SetValue(&CODECAPI_AVEncCommonBufferSize, &VARIANT::from(kbps * 1000 / 8 * 2 / fps));
            }
        }
    }

    /// Feeds one NV12 picture. False when the encoder has no room for it now (the frame is dropped and counted).
    pub fn encode(&mut self, d: &Device, frame: &Frame, time: i64, key: bool) -> Result<bool> {
        if self.hardware {
            let mut done = std::mem::take(&mut self.pending);
            let pumped = self.pump(&mut done);
            self.pending = done;
            pumped?;
            if self.need_input == 0 {
                return Ok(false);
            }
        }
        if key {
            if let Some(c) = &self.codec {
                unsafe {
                    let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
                }
            }
        }
        let buffer = match frame {
            Frame::Texture(nv12) if self.hardware => unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)? },
            Frame::Texture(nv12) => self.cpu_buffer(d, nv12)?,
            Frame::Memory(_) if self.hardware => return Err(windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, "the hardware encoder takes only GPU pictures")),
            Frame::Memory(b) => b.clone(),
        };
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.fps.max(1)))?;
            match self.mft.ProcessInput(self.in_id, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        if self.hardware {
            self.need_input -= 1;
        }
        self.submitted += 1;
        self.starved = false;
        self.first_in.get_or_insert_with(std::time::Instant::now);
        Ok(true)
    }

    /// The software encoder takes CPU memory: the NV12 texture read back, its two planes packed.
    fn cpu_buffer(&mut self, d: &Device, nv12: &ID3D11Texture2D) -> Result<IMFMediaBuffer> {
        if self.staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.w,
                Height: self.h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut t = None;
            unsafe { d.device.CreateTexture2D(&desc, None, Some(&mut t))? };
            self.staging = t;
        }
        let staging = self.staging.as_ref().ok_or_else(windows::core::Error::empty)?;
        let (w, h) = (self.w as usize, self.h as usize);
        unsafe {
            d.ctx.CopyResource(staging, nv12);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            d.ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            // Whatever happens below, the staging texture is unmapped again.
            let copied = memory_buffer(w * h * 3 / 2, |dst| {
                let pitch = mapped.RowPitch as usize;
                let src = mapped.pData as *const u8;
                // Y: h rows; UV: h/2 rows, each w bytes, right below the Y plane in the mapping.
                for row in 0..h + h / 2 {
                    std::ptr::copy_nonoverlapping(src.add(row * pitch), dst.as_mut_ptr().add(row * w), w);
                }
                Ok(())
            });
            d.ctx.Unmap(staging, 0);
            copied
        }
    }

    /// What the encoder has finished.
    pub fn poll(&mut self) -> Result<Vec<Encoded>> {
        let mut out = std::mem::take(&mut self.pending);
        if self.hardware {
            self.pump(&mut out)?;
        } else {
            while let Some(e) = self.output()? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// The hardware encoder's events: room for input, output ready.
    fn pump(&mut self, out: &mut Vec<Encoded>) -> Result<()> {
        let Some(events) = self.events.clone() else { return Ok(()) };
        loop {
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            match unsafe { event.GetType()? } {
                t if t == METransformNeedInput.0 as u32 => self.need_input += 1,
                t if t == METransformHaveOutput.0 as u32 => {
                    if let Some(e) = self.output()? {
                        out.push(e);
                    }
                }
                _ => {}
            }
        }
    }

    fn output(&mut self) -> Result<Option<Encoded>> {
        let sample = if self.provides_samples {
            None
        } else {
            unsafe {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                Some(s)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: self.out_id, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
        let mut status = 0u32;
        let result = unsafe { self.mft.ProcessOutput(0, &mut buffers, &mut status) };
        let sample = unsafe { ManuallyDrop::take(&mut buffers[0].pSample) };
        drop(unsafe { ManuallyDrop::take(&mut buffers[0].pEvents) });
        match result {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                self.starved = true;
                return Ok(None);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                unsafe {
                    let t = self.mft.GetOutputAvailableType(self.out_id, 0)?;
                    self.mft.SetOutputType(self.out_id, &t, 0)?;
                    self.sequence_header = blob(&t, &MF_MT_MPEG_SEQUENCE_HEADER).or(self.sequence_header.take());
                }
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
        let Some(sample) = sample else { return Ok(None) };
        unsafe {
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1;
            let time = sample.GetSampleTime().unwrap_or(0);
            // Bits 0-15 are the default QP (the layout `CODECAPI_AVEncVideoEncodeQP` documents).
            let qp = sample.GetUINT64(&MFSampleExtension_VideoEncodeQP).ok().map(|v| (v & 0xffff) as u32).filter(|q| *q <= 51);
            self.delivered += 1;
            self.starved = false;
            if self.first_output_ms.is_none() {
                self.first_output_ms = self.first_in.map(|at| at.elapsed().as_secs_f64() * 1000.0);
            }
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize).to_vec();
            buffer.Unlock()?;
            Ok(Some(Encoded { data, key, time, qp }))
        }
    }
}

/// A buffer of `len` bytes in CPU memory for the software encoder, written by `fill`.
pub fn memory_buffer(len: usize, fill: impl FnOnce(&mut [u8]) -> std::result::Result<(), &'static str>) -> Result<IMFMediaBuffer> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(len as u32)?;
        let mut dst: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut dst, None, None)?;
        let filled = fill(std::slice::from_raw_parts_mut(dst, len));
        buffer.Unlock()?;
        filled.map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e))?;
        buffer.SetCurrentLength(len as u32)?;
        Ok(buffer)
    }
}

/// Whether a setting read back as `got` is the `want` that was set: for a switch, any non-zero is on.
fn kept(want: i64, got: i64, flag: bool) -> bool {
    if flag {
        (want != 0) == (got != 0)
    } else {
        want == got
    }
}

fn blob(t: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    unsafe {
        let size = t.GetBlobSize(key).ok()?;
        let mut buf = vec![0u8; size as usize];
        t.GetBlob(key, &mut buf, None).ok()?;
        Some(buf)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}
