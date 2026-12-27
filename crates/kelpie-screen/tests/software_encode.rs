//! The helper's encoding path on a machine with no GPU worth the name (a CI runner): the inbox software H.264 encoder fed through the same
//! converter the stream uses, and what comes out made ready for the phone. Windows only.

#![cfg(all(windows, feature = "helper"))]

use kelpie_screen::geom::Rect;
use kelpie_screen::hevc;
use kelpie_screen::sps::{self, nal_type, nal_units, NAL_SPS};
use kelpie_screen::win::convert::{Converter, Frame};
use kelpie_screen::win::d3d::{Device, Readback};
use kelpie_screen::win::encode_mf::{self, Encoder};
use windows::Win32::Graphics::Direct3D11::{D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// A picture that changes every frame: a bar moving across a gradient, and some text-like stripes.
fn pattern(w: u32, h: u32, frame: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let bar = (x + frame * 12) % w < 40;
            let stripe = y % 12 < 2 && x % 7 < 4;
            let v = if bar { 255 } else if stripe { 20 } else { (x * 255 / w) as u8 as u32 };
            px[i..i + 4].copy_from_slice(&[v as u8, (y * 255 / h) as u8, 128, 255]);
        }
    }
    px
}

// Media Foundation's inbox encoder and a D3D11 device are on every Windows desktop and on `windows-latest`. The CPU converter is always run;
// the video processor too where the device has one.
#[test]
fn the_software_encoder_makes_every_frame_and_each_keyframe_says_no_reordering() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    encode_mf::startup().expect("Media Foundation");
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.expect("DXGI");
    let adapter = unsafe { factory.EnumAdapters1(0) }.expect("an adapter (the basic render driver at least)");
    let d = Device::on(&adapter).expect("a D3D11 device");
    // The same size; and a 1024×768 screen at the software rung a stream starts on there (960×720 at 15 fps), scaled.
    // The CPU converter always, and the video processor too where the graphics have one.
    let paths: &[bool] = if d.video { &[true, false] } else { &[true] };
    println!("device: video {}, warp {}, why not video: {:?}", d.video, d.warp, d.fallback);
    for (&cpu, (src, (w, h), fps, kbps)) in paths.iter().flat_map(|c| [(c, ((640u32, 360u32), (640u32, 360u32), 30u32, 1000u32)), (c, ((1024, 768), (960, 720), 15, 1500))]) {
        println!("{} converter, {}x{} to {w}x{h} at {fps} fps", if cpu { "CPU" } else { "GPU" }, src.0, src.1);
        let tex = d.frame_texture(src.0, src.1).expect("a frame texture");
        let mut conv = Converter::new(&d, src, None, (w, h), fps, cpu).expect("a converter");
        let mut readback = Readback::new();
        let mut enc = Encoder::open(&d, w, h, fps, kbps, false, false).expect("the inbox software encoder");
        assert!(!enc.hardware);
        let mut params = sps::Params::default();
        if let Some(header) = &enc.sequence_header {
            params.seed(header);
        }
        let mut out = Vec::new();
        for i in 0..40u32 {
            let px = pattern(src.0, src.1, i);
            unsafe { d.ctx.UpdateSubresource(&tex, 0, None, px.as_ptr() as *const _, src.0 * 4, 0) };
            let nv12 = conv.convert(&d, &mut readback, false, &tex).expect("converted");
            let time = i64::from(i) * 10_000_000 / i64::from(fps);
            assert!(enc.encode(&d, &nv12, time, i == 0).unwrap_or_else(|e| panic!("{w}x{h}: encoded: {e}")), "{w}x{h}: the software encoder takes every frame");
            out.extend(enc.poll().expect("polled"));
        }
        for _ in 0..10 {
            out.extend(enc.poll().expect("polled"));
        }
        assert!(out.len() >= 30, "{w}x{h}: {} frames out of 40", out.len());
        let fixed: Vec<Vec<u8>> = out.iter().filter_map(|e| params.fix(&e.data)).collect();
        assert_eq!(fixed.len(), out.len(), "{w}x{h}: every access unit is usable");
        assert!(sps::is_keyframe(&fixed[0]), "{w}x{h}: the first is a keyframe");
        let first_sps = nal_units(&fixed[0]).into_iter().find(|n| nal_type(n) == NAL_SPS).expect("a keyframe carries its SPS");
        let parsed = sps::parse_sps(first_sps).expect("an SPS that reads");
        assert_eq!((parsed.width, parsed.height, parsed.max_num_reorder_frames), (w, h, Some(0)));
        // A long GOP: no keyframe nobody asked for.
        assert!(fixed[1..].iter().all(|au| !sps::is_keyframe(au)), "{w}x{h}: keyframes only when asked");
    }
}
/// The Y plane of a converted picture, its rows `w` bytes long.
fn luma(d: &Device, f: &Frame, w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h) as usize);
    unsafe {
        match f {
            Frame::Memory(b) => {
                let mut p = std::ptr::null_mut();
                b.Lock(&mut p, None, None).expect("locked");
                out.extend_from_slice(std::slice::from_raw_parts(p, (w * h) as usize));
                b.Unlock().expect("unlocked");
            }
            Frame::Texture(t) => {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                t.GetDesc(&mut desc);
                (desc.Usage, desc.BindFlags, desc.CPUAccessFlags, desc.MiscFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0);
                let mut staging = None;
                d.device.CreateTexture2D(&desc, None, Some(&mut staging)).expect("a staging texture");
                let staging = staging.expect("a staging texture");
                d.ctx.CopyResource(&staging, t);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                d.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).expect("mapped");
                for y in 0..h {
                    out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), w as usize));
                }
                d.ctx.Unmap(&staging, 0);
            }
        }
    }
    out
}

fn device() -> Device {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    encode_mf::startup().expect("Media Foundation");
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.expect("DXGI");
    Device::on(&unsafe { factory.EnumAdapters1(0) }.expect("an adapter")).expect("a D3D11 device")
}

// While the phone is zoomed in: the part it shows, pixel for pixel, and another part from the same converter.
#[test]
fn a_part_of_the_picture_is_converted_at_the_source_s_own_resolution() {
    let d = device();
    let (w, h) = (1280u32, 720u32);
    // Grey blocks of 16 pixels, each its own shade by where it is.
    let shade = |x: u32, y: u32| ((x / 16 * 3 + y / 16 * 5) % 200) as u8 + 20;
    let px: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| [shade(x, y), shade(x, y), shade(x, y), 255])).collect();
    let tex = d.frame_texture(w, h).expect("a frame texture");
    unsafe { d.ctx.UpdateSubresource(&tex, 0, None, px.as_ptr() as *const _, w * 4, 0) };
    let paths: &[bool] = if d.video { &[true, false] } else { &[true] };
    for &cpu in paths {
        let mut readback = Readback::new();
        let a = Rect::new(320, 160, 640, 384);
        let b = Rect::new(640, 336, 640, 384);
        let mut conv = Converter::new(&d, (w, h), Some(a), (640, 384), 30, cpu).expect("a converter");
        for part in [a, b] {
            conv.set_part(Some(part));
            let frame = conv.convert(&d, &mut readback, false, &tex).expect("converted");
            let got = luma(&d, &frame, 640, 384);
            for (x, y) in [(8u32, 8u32), (24, 8), (328, 200), (632, 376)] {
                let want = 16.0 + f64::from(shade(part.x as u32 + x, part.y as u32 + y)) * 219.0 / 255.0;
                let v = f64::from(got[(y * 640 + x) as usize]);
                assert!((v - want).abs() <= 2.0, "cpu {cpu}, part {part:?}, at {x},{y}: {v}, not {want}");
            }
        }
    }
}

// Only where the graphics have an H.265 encoder; elsewhere the stream stays H.264.
#[test]
fn the_hardware_h265_encoder_gives_keyframes_a_phone_can_start_at() {
    let d = device();
    if !d.video || !encode_mf::has_hevc() {
        println!("no hardware H.265 encoder here: not tested");
        return;
    }
    let (w, h, fps) = (768u32, 1072u32, 30u32);
    let tex = d.frame_texture(w, h).expect("a frame texture");
    let mut conv = Converter::new(&d, (w, h), None, (w, h), fps, false).expect("a converter");
    let mut readback = Readback::new();
    let mut enc = Encoder::open(&d, w, h, fps, 1000, true, true).expect("an encoder");
    if !enc.hevc {
        println!("the H.265 encoder did not open: not tested");
        return;
    }
    let mut params = hevc::Params::default();
    if let Some(header) = &enc.sequence_header {
        params.seed(header);
    }
    let mut out = Vec::new();
    for i in 0..30u32 {
        let px = pattern(w, h, i);
        unsafe { d.ctx.UpdateSubresource(&tex, 0, None, px.as_ptr() as *const _, w * 4, 0) };
        let nv12 = conv.convert(&d, &mut readback, false, &tex).expect("converted");
        let began = std::time::Instant::now();
        while !enc.encode(&d, &nv12, i64::from(i) * 333_333, i == 0 || i == 20).expect("encoded") && began.elapsed().as_secs() < 2 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            out.extend(enc.poll().expect("polled"));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        out.extend(enc.poll().expect("polled"));
    }
    assert!(out.len() >= 25, "{} frames out of 30", out.len());
    let fixed: Vec<Vec<u8>> = out.iter().map(|e| params.fix(&e.data).expect("a usable access unit")).collect();
    let keys = fixed.iter().filter(|au| hevc::is_keyframe(au)).count();
    assert!(hevc::is_keyframe(&fixed[0]) && keys == 2, "a keyframe first and when asked, no other: {keys}");
    // Said in the order given: no frame waits for a later one.
    assert!(out.windows(2).all(|p| p[0].time < p[1].time));
}
