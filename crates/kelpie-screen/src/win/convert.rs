//! BGRA → NV12 at the encoder's size, on the GPU (D3D11 video processor), into a small ring of output textures so that a hardware encoder
//! that still holds one is never written over. BT.709 limited range out, as H.264 decoders expect by default. Where the graphics have no
//! video processor, on the CPU instead (`crate::cpu_convert`, the same colours) from the picture read back, for the software encoder.

use windows::core::{Interface, Result, BOOL};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL};
use windows::Win32::Media::MediaFoundation::IMFMediaBuffer;

use super::d3d::{Device, Readback};
use super::encode_mf::memory_buffer;
use crate::cpu_convert::Scaler;
use crate::geom::Rect;

/// The part of a `src` picture that is encoded: all of it unless the phone is zoomed in (`crate::region`).
fn part_of(part: Option<Rect>, src: (u32, u32)) -> Rect {
    let whole = Rect::new(0, 0, src.0 as i32, src.1 as i32);
    part.and_then(|p| p.intersect(whole)).unwrap_or(whole)
}

/// Outputs in the ring: the hardware encoder holds at most two frames (`encode_mf`).
const RING: usize = 3;

pub enum Converter {
    Gpu(Gpu),
    /// The scaler of the part, the picture's size, and where the part is.
    Cpu(Scaler, (u32, u32), Rect),
}

impl Converter {
    /// On the GPU, or on the CPU when `cpu` (a device without video support, or a video processor that could not be made).
    /// `part`: only this much of the picture, at the encoder's size.
    pub fn new(d: &Device, src: (u32, u32), part: Option<Rect>, out: (u32, u32), fps: u32, cpu: bool) -> Result<Converter> {
        let mut c = if cpu { Converter::Cpu(Scaler::new(src, out), src, part_of(None, src)) } else { Converter::Gpu(Gpu::new(d, src, out, fps)?) };
        c.set_part(part);
        Ok(c)
    }

    /// Another part of the same picture, at the same encoded size.
    pub fn set_part(&mut self, part: Option<Rect>) {
        match self {
            Converter::Gpu(g) => g.set_part(part_of(part, g.src)),
            Converter::Cpu(scaler, src, at) => {
                let part = part_of(part, *src);
                if scaler.src != (part.w as u32, part.h as u32) {
                    *scaler = Scaler::new((part.w as u32, part.h as u32), scaler.out);
                }
                *at = part;
            }
        }
    }

    pub fn cpu(&self) -> bool {
        matches!(self, Converter::Cpu(..))
    }

    /// `input` (BGRA, `src`) for the encoder. On the CPU the picture comes through `readback` (the tiles' staging texture), read here unless
    /// `read_whole` says the tiles' readback of this frame already brought all of it.
    pub fn convert(&mut self, d: &Device, readback: &mut Readback, read_whole: bool, input: &ID3D11Texture2D) -> Result<Frame> {
        match self {
            Converter::Gpu(c) => c.convert(input).map(Frame::Texture),
            Converter::Cpu(scaler, src, at) => {
                if !read_whole {
                    readback.read(d, input, src.0, src.1)?;
                }
                let stride = readback.stride;
                let px = readback.buf.get(at.y as usize * stride + at.x as usize * 4..).unwrap_or_default();
                memory_buffer(scaler.out_len(), |nv12| scaler.convert(px, stride, nv12)).map(Frame::Memory)
            }
        }
    }
}

/// A picture converted for the encoder: an NV12 texture (GPU), or NV12 in memory (CPU).
pub enum Frame {
    Texture(ID3D11Texture2D),
    Memory(IMFMediaBuffer),
}

pub struct Gpu {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    inputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    next: usize,
    pub src: (u32, u32),
    pub out: (u32, u32),
}

impl Gpu {
    pub fn new(d: &Device, src: (u32, u32), out: (u32, u32), fps: u32) -> Result<Gpu> {
        let vdev: ID3D11VideoDevice = d.device.cast()?;
        let vctx: ID3D11VideoContext = d.ctx.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps.max(1), Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: src.0,
            InputHeight: src.1,
            OutputFrameRate: rate,
            OutputWidth: out.0,
            OutputHeight: out.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = unsafe { vdev.CreateVideoProcessorEnumerator(&desc)? };
        let processor = unsafe { vdev.CreateVideoProcessor(&enumerator, 0)? };
        unsafe {
            // Input: full-range RGB (all bits 0). Output: YCbCr (bit 0 is playback usage, 0), BT.709 matrix (bit 2), nominal range 16-235 (bits 4-5 = 1).
            let input_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let output_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0b01_0100 };
            vctx.VideoProcessorSetStreamColorSpace(&processor, 0, &input_space);
            vctx.VideoProcessorSetOutputColorSpace(&processor, &output_space);
            vctx.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&RECT { left: 0, top: 0, right: src.0 as i32, bottom: src.1 as i32 }));
            vctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&RECT { left: 0, top: 0, right: out.0 as i32, bottom: out.1 as i32 }));
            vctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&RECT { left: 0, top: 0, right: out.0 as i32, bottom: out.1 as i32 }));
        }
        let mut outputs = Vec::with_capacity(RING);
        for _ in 0..RING {
            let tex = d.texture(out.0, out.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
            let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } } };
            let mut view = None;
            unsafe { vdev.CreateVideoProcessorOutputView(&tex, &enumerator, &view_desc, Some(&mut view))? };
            outputs.push((tex, view.ok_or_else(windows::core::Error::empty)?));
        }
        Ok(Gpu { vdev, vctx, enumerator, processor, outputs, inputs: Vec::new(), next: 0, src, out })
    }

    fn set_part(&mut self, part: Rect) {
        let r = RECT { left: part.x, top: part.y, right: part.right(), bottom: part.bottom() };
        unsafe { self.vctx.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&r)) };
    }

    fn input_view(&mut self, tex: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorInputView> {
        if let Some((_, v)) = self.inputs.iter().find(|(t, _)| t == tex) {
            return Ok(v.clone());
        }
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } } };
        let mut view = None;
        unsafe { self.vdev.CreateVideoProcessorInputView(tex, &self.enumerator, &desc, Some(&mut view))? };
        let view = view.ok_or_else(windows::core::Error::empty)?;
        // A few textures feed this (the capture's): keep their views, the oldest out first.
        if self.inputs.len() >= 4 {
            self.inputs.remove(0);
        }
        self.inputs.push((tex.clone(), view.clone()));
        Ok(view)
    }

    /// `input` (BGRA, `src`) converted into the next NV12 output of the ring.
    pub fn convert(&mut self, input: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        let view = self.input_view(input)?;
        let (tex, out_view) = self.outputs[self.next].clone();
        self.next = (self.next + 1) % self.outputs.len();
        let stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: BOOL::from(true), pInputSurface: std::mem::ManuallyDrop::new(Some(view)), ..Default::default() };
        let streams = [stream];
        let done = unsafe { self.vctx.VideoProcessorBlt(&self.processor, &out_view, 0, &streams) };
        // The stream's view reference is ours to release.
        for s in streams {
            drop(std::mem::ManuallyDrop::into_inner(s.pInputSurface));
        }
        done.map(|()| tex)
    }
}
