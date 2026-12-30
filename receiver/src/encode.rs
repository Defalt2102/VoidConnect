//! H.264. The graphics chip does it where Media Foundation offers that, otherwise OpenH264 on the processor.
//! Always baseline without reordering, so every picture can be shown the moment it arrives.
use anyhow::{anyhow, bail, Result};
use openh264::{encoder as oh, formats::YUVSlices, OpenH264API};
use std::{mem::ManuallyDrop, time::{Duration, Instant}};
use windows::{
    core::{Interface, GUID},
    Win32::{Media::MediaFoundation::*, System::{Com::*, LibraryLoader::*, Variant::*}},
};
use yuv::{YuvBiPlanarImageMut, YuvChromaSubsampling, YuvConversionMode, YuvPlanarImageMut, YuvRange, YuvStandardMatrix};

pub struct Packet { pub key: bool, pub data: Vec<u8> }

pub trait Encoder {
    /// Picture as BGRA. None if the encoder keeps it for the next call.
    fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Option<Packet>>;
    fn bitrate(&mut self, kbps: u32);
    fn name(&self) -> &str;
    /// Most pictures a second that make sense with it.
    fn most(&self) -> u32 { 60 }
}
/// Width and height have to be even.
pub fn new(w: u32, h: u32, fps: u32, kbps: u32) -> Result<Box<dyn Encoder>> {
    // Small previews aren't worth one of the few places on a graphics chip.
    if w >= 640 && std::env::var_os("VOIDCONNECT_SOFTWARE").is_none() {
        if let Ok(e) = Hardware::new(w, h, fps, kbps) { return Ok(Box::new(e)) }
    }
    Ok(Box::new(Software::new(w, h, fps.min(30), kbps)?))
}

struct Software { enc: oh::Encoder, pic: YuvPlanarImageMut<'static, u8>, w: usize, h: usize }
impl Software {
    fn new(w: u32, h: u32, fps: u32, kbps: u32) -> Result<Self> {
        let c = oh::EncoderConfig::new()
            .bitrate(oh::BitRate::from_bps(kbps * 1000))
            .max_frame_rate(oh::FrameRate::from_hz(fps as f32))
            .usage_type(oh::UsageType::ScreenContentRealTime)
            .rate_control_mode(oh::RateControlMode::Bitrate)
            .skip_frames(false)
            .num_threads(std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4)) as u16);
        Ok(Self {
            enc: oh::Encoder::with_api_config(OpenH264API::from_source(), c)?,
            pic: YuvPlanarImageMut::alloc(w, h, YuvChromaSubsampling::Yuv420),
            w: w as usize, h: h as usize,
        })
    }
}
impl Encoder for Software {
    fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Option<Packet>> {
        yuv::bgra_to_yuv420(&mut self.pic, bgra, self.w as u32 * 4, YuvRange::Limited, YuvStandardMatrix::Bt709, YuvConversionMode::Balanced).map_err(|e| anyhow!("{e:?}"))?;
        if key { self.enc.force_intra_frame(); }
        let p = &self.pic;
        let src = YUVSlices::new((p.y_plane.borrow(), p.u_plane.borrow(), p.v_plane.borrow()), (self.w, self.h), (p.y_stride as usize, p.u_stride as usize, p.v_stride as usize));
        let out = self.enc.encode(&src)?;
        let key = matches!(out.frame_type(), oh::FrameType::IDR | oh::FrameType::I);
        let data = out.to_vec();
        Ok((!data.is_empty()).then_some(Packet { key, data }))
    }
    fn bitrate(&mut self, kbps: u32) {
        use openh264_sys2::*;
        let mut b = SBitrateInfo { iLayer: SPATIAL_LAYER_ALL, iBitrate: kbps as i32 * 1000 };
        unsafe { self.enc.raw_api().set_option(ENCODER_OPTION_BITRATE, &mut b as *mut _ as *mut _); }
    }
    fn name(&self) -> &str { "Processor" }
    fn most(&self) -> u32 { 30 }
}

struct Hardware {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    api: ICodecAPI,
    name: String,
    pic: YuvBiPlanarImageMut<'static, u8>,
    w: u32, h: u32,
    tick: i64, step: i64,
    wants: u32,
    from: Instant,
}
fn there(dll: &str) -> bool {
    let n: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    unsafe { LoadLibraryExW(windows::core::PCWSTR(n.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).is_ok() }
}
fn var_u32(v: u32) -> VARIANT { VARIANT::from(v) }
fn var_bool(v: bool) -> VARIANT { VARIANT::from(v) }
fn pair64(a: u32, b: u32) -> u64 { (a as u64) << 32 | b as u64 }

impl Hardware {
    fn new(w: u32, h: u32, fps: u32, kbps: u32) -> Result<Self> {
        if !there("mfplat.dll") || !there("mf.dll") { bail!("no Media Foundation") }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let (mut list, mut n) = (std::ptr::null_mut(), 0);
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &mut list, &mut n)?;
            let all: Vec<Option<IMFActivate>> = (0..n as usize).map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as _));
            let mut last = anyhow!("no hardware encoder");
            for a in all.into_iter().flatten() {
                match Self::start(&a, w, h, fps, kbps) { Ok(e) => return Ok(e), Err(e) => last = e }
            }
            Err(last)
        }
    }
    unsafe fn start(a: &IMFActivate, w: u32, h: u32, fps: u32, kbps: u32) -> Result<Self> {
        let mut name = windows::core::PWSTR::null();
        let mut len = 0;
        let label = if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len).is_ok() {
            let s = name.to_string().unwrap_or_default();
            CoTaskMemFree(Some(name.0 as _));
            s
        } else { "Graphics chip".into() };
        let mft: IMFTransform = a.ActivateObject()?;
        let at = mft.GetAttributes()?;
        if at.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 { bail!("not a hardware encoder") }
        at.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let _ = at.SetUINT32(&MF_LOW_LATENCY, 1);
        let api: ICodecAPI = mft.cast()?;
        let set = |k: &GUID, v: VARIANT| api.SetValue(k, &v);
        let _ = set(&CODECAPI_AVEncCommonRateControlMode, var_u32(eAVEncCommonRateControlMode_CBR.0 as u32));
        let _ = set(&CODECAPI_AVLowLatencyMode, var_bool(true));
        let _ = set(&CODECAPI_AVEncMPVDefaultBPictureCount, var_u32(0));
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair64(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair64(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair64(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
        mft.SetOutputType(0, &t, 0)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair64(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair64(fps, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        mft.SetInputType(0, &t, 0)?;
        // Key pictures only on demand, they're the ones that make a slow line stutter.
        let _ = set(&CODECAPI_AVEncMPVGOPSize, var_u32(fps * 600));
        let events: IMFMediaEventGenerator = mft.cast()?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        let step = 10_000_000 / fps.max(1) as i64;
        let mut e = Self { mft, events, api, name: label, pic: YuvBiPlanarImageMut::alloc(w, h, YuvChromaSubsampling::Yuv420), w, h, tick: 0, step, wants: 0, from: Instant::now() };
        // Some drivers sign up and then refuse to work. Better to find out here.
        let black = vec![0u8; (w * h * 4) as usize];
        for _ in 0..3 { if e.encode(&black, true)?.is_some() { return Ok(e) } }
        bail!("the hardware encoder keeps its pictures")
    }
    /// True for a finished picture, false if it wants another one or time's up.
    unsafe fn turn(&mut self, until: Instant) -> Result<Option<bool>> {
        loop {
            match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(e) => {
                    e.GetStatus()?.ok()?;
                    match MF_EVENT_TYPE(e.GetType()? as i32) {
                        t if t == METransformNeedInput => { self.wants += 1; return Ok(Some(false)) }
                        t if t == METransformHaveOutput => return Ok(Some(true)),
                        _ => {}
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() > until { return Ok(None) }
                    std::thread::sleep(Duration::from_micros(300));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    unsafe fn take(&mut self) -> Result<Packet> {
        let info = self.mft.GetOutputStreamInfo(0)?;
        let own = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
        let sample = if own { None } else {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(self.w * self.h * 2))?)?;
            Some(s)
        };
        let mut b = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
        let mut st = 0;
        let r = self.mft.ProcessOutput(0, &mut b, &mut st);
        let s = ManuallyDrop::take(&mut b[0].pSample);
        drop(ManuallyDrop::take(&mut b[0].pEvents));
        r?;
        let s = s.ok_or_else(|| anyhow!("no output"))?;
        let buf = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        buf.Lock(&mut p, None, Some(&mut n))?;
        let data = std::slice::from_raw_parts(p, n as usize).to_vec();
        buf.Unlock()?;
        let key = has_idr(&data);
        Ok(Packet { key, data: if key { crate::sps::at_once(data) } else { data } })
    }
}
/// Looks for a key picture in the Annex B stream.
pub fn has_idr(d: &[u8]) -> bool {
    d.windows(4).any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 31 == 5)
}
impl Encoder for Hardware {
    fn encode(&mut self, bgra: &[u8], key: bool) -> Result<Option<Packet>> {
        yuv::bgra_to_yuv_nv12(&mut self.pic, bgra, self.w * 4, YuvRange::Limited, YuvStandardMatrix::Bt709, YuvConversionMode::Balanced).map_err(|e| anyhow!("{e:?}"))?;
        unsafe {
            let mut late = None;
            let until = Instant::now() + Duration::from_millis(500);
            while self.wants == 0 {
                match self.turn(until)? { Some(true) => late = Some(self.take()?), Some(false) => {}, None => bail!("the hardware encoder hangs") }
            }
            if key { let _ = self.api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1)); }
            let (w, h) = (self.w as usize, self.h as usize);
            let buf = MFCreateMemoryBuffer((w * h * 3 / 2) as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            let (y, uv, ys, us) = (self.pic.y_plane.borrow(), self.pic.uv_plane.borrow(), self.pic.y_stride as usize, self.pic.uv_stride as usize);
            for r in 0..h { std::ptr::copy_nonoverlapping(y[r * ys..].as_ptr(), p.add(r * w), w) }
            for r in 0..h / 2 { std::ptr::copy_nonoverlapping(uv[r * us..].as_ptr(), p.add((h + r) * w), w) }
            buf.Unlock()?;
            buf.SetCurrentLength((w * h * 3 / 2) as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            // Real time, so that the rate control knows about pauses.
            self.tick = (self.from.elapsed().as_nanos() as i64 / 100).max(self.tick + 1);
            s.SetSampleTime(self.tick)?;
            s.SetSampleDuration(self.step)?;
            self.mft.ProcessInput(0, &s, 0)?;
            self.wants -= 1;
            if late.is_some() { return Ok(late) }
            let until = Instant::now() + Duration::from_millis(if key { 250 } else { 60 });
            loop {
                match self.turn(until)? { Some(true) => return Ok(Some(self.take()?)), Some(false) => {}, None => return Ok(None) }
            }
        }
    }
    fn bitrate(&mut self, kbps: u32) { unsafe { let _ = self.api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(kbps * 1000)); } }
    fn name(&self) -> &str { &self.name }
}
impl Drop for Hardware {
    fn drop(&mut self) { unsafe { let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0); if let Ok(s) = self.mft.cast::<IMFShutdown>() { let _ = s.Shutdown(); } } }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(w: usize, h: usize, t: usize) -> Vec<u8> {
        (0..w * h).flat_map(|i| { let (x, y) = (i % w, i / w); [(x + t * 3) as u8, (y ^ x) as u8, if (x / 8 + y / 16 + t) % 5 == 0 { 230 } else { 20 }, 255] }).collect()
    }
    fn works(mut e: Box<dyn Encoder>, w: usize, h: usize) {
        let mut dec = openh264::decoder::Decoder::new().unwrap();
        let pics: Vec<_> = (0..8).map(|t| picture(w, h, t)).collect();
        let (mut shown, mut time) = (0, Duration::ZERO);
        for t in 0..60 {
            if t == 30 { e.bitrate(2500) }
            let s = Instant::now();
            let p = e.encode(&pics[t % 8], t == 0 || t == 20).unwrap();
            time += s.elapsed();
            if let Some(p) = p {
                if t == 0 || t == 20 { assert!(p.key, "no key picture on demand") }
                if dec.decode(&p.data).unwrap().is_some() { shown += 1 }
            }
        }
        println!("{} {w}x{h}: {:?} each, {shown} of 60 shown", e.name(), time / 60);
        assert!(shown >= 58);
    }
    #[test]
    fn software() { works(Box::new(Software::new(1920, 1080, 30, 8000).unwrap()), 1920, 1080); works(Box::new(Software::new(480, 270, 5, 300).unwrap()), 480, 270) }
    #[test]
    fn hardware() {
        match Hardware::new(1920, 1080, 60, 12000) { Ok(e) => works(Box::new(e), 1920, 1080), Err(e) => println!("no hardware encoder here: {e}") }
    }
}
