//! Camera pictures through Media Foundation, as grayscale. `cameras` only
//! lists the devices (nothing is switched on); `Camera::open` starts one,
//! `Camera::open_file` reads a video file the same way (tests). Pictures stay
//! in memory; nothing is saved.
//!
//! All calls of one `Camera` must come from the thread that opened it
//! (COM, multithreaded apartment).

use crate::image::Gray;
use std::path::Path;
use windows::core::{GUID, HSTRING, PWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

/// A camera as Windows names it.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraInfo {
    pub name: String,
    /// The device's symbolic link (opens exactly this camera).
    pub id: String,
}

const MF_VERSION: u32 = 0x0002_0070;
const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Pictures wider than this are not needed (the networks see 288 × 224).
const MAX_WIDTH: u32 = 1280;

fn err(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {e}")
}

/// COM and Media Foundation for this thread; Media Foundation stops when it
/// is dropped (reference counted by Windows).
struct Mf;

impl Mf {
    fn start() -> Result<Mf, String> {
        unsafe {
            // (S_FALSE = already initialised; a thread in another apartment
            // still works for Media Foundation)
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| err("MFStartup", e))?;
        }
        Ok(Mf)
    }
}

impl Drop for Mf {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn string_of(attrs: &IMFActivate, key: &GUID) -> Option<String> {
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        attrs.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn video_capture_attributes() -> Result<IMFAttributes, String> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2).map_err(|e| err("MFCreateAttributes", e))?;
        let attrs = attrs.ok_or("MFCreateAttributes")?;
        attrs
            .SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)
            .map_err(|e| err("SetGUID", e))?;
        Ok(attrs)
    }
}

/// The video cameras of this computer (only listed, none is switched on).
pub fn cameras() -> Result<Vec<CameraInfo>, String> {
    let _mf = Mf::start()?;
    unsafe {
        let attrs = video_capture_attributes()?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut list, &mut count).map_err(|e| err("MFEnumDeviceSources", e))?;
        let mut out = Vec::new();
        for i in 0..count as usize {
            // take ownership so each is released
            if let Some(a) = std::ptr::read(list.add(i)) {
                let name = string_of(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default();
                if let Some(id) = string_of(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK) {
                    out.push(CameraInfo { name, id });
                }
            }
        }
        if !list.is_null() {
            CoTaskMemFree(Some(list as *const _));
        }
        Ok(out)
    }
}

/// The pixel layout a picture arrives in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    /// NV12 or I420: the luma plane comes first.
    Planar,
    /// YUY2: luma in every second byte.
    Yuy2,
    /// RGB32 (BGRA).
    Rgb32,
}

pub struct Camera {
    reader: IMFSourceReader,
    source: Option<IMFMediaSource>,
    pub width: u32,
    pub height: u32,
    layout: Layout,
    default_stride: i32,
    _mf: Mf,
}

fn frame_size(t: &IMFMediaType) -> Option<(u32, u32)> {
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    Some(((v >> 32) as u32, v as u32))
}

fn frame_rate(t: &IMFMediaType) -> f64 {
    match unsafe { t.GetUINT64(&MF_MT_FRAME_RATE) } {
        Ok(v) if v as u32 != 0 => (v >> 32) as f64 / (v as u32) as f64,
        _ => 0.0,
    }
}

fn reader_attributes() -> Result<IMFAttributes, String> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2).map_err(|e| err("MFCreateAttributes", e))?;
        let attrs = attrs.ok_or("MFCreateAttributes")?;
        // decoding (MJPG, H.264) and colour conversion by the reader
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).map_err(|e| err("SetUINT32", e))?;
        attrs.SetUINT32(&MF_LOW_LATENCY, 1).map_err(|e| err("SetUINT32", e))?;
        Ok(attrs)
    }
}

impl Camera {
    /// Switches the camera `id` on (from `cameras`).
    pub fn open(id: &str) -> Result<Camera, String> {
        let mf = Mf::start()?;
        unsafe {
            let attrs = video_capture_attributes()?;
            attrs
                .SetString(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, &HSTRING::from(id))
                .map_err(|e| err("SetString", e))?;
            let source = MFCreateDeviceSource(&attrs).map_err(|e| err("MFCreateDeviceSource", e))?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &reader_attributes()?)
                .map_err(|e| err("MFCreateSourceReaderFromMediaSource", e))?;
            // the camera's own format closest to 640 pixels wide at 25-30 frames
            let mut best: Option<(f64, IMFMediaType)> = None;
            for i in 0.. {
                let Ok(t) = reader.GetNativeMediaType(FIRST_VIDEO, i) else { break };
                let Some((w, h)) = frame_size(&t) else { continue };
                if w == 0 || h == 0 || w > MAX_WIDTH {
                    continue;
                }
                let fps = frame_rate(&t);
                let cost = (w as f64 - 640.0).abs() / 640.0 + if fps >= 24.0 { 0.0 } else { 1.0 } + (fps - 30.0).abs() / 300.0;
                if best.as_ref().is_none_or(|(c, _)| cost < *c) {
                    best = Some((cost, t));
                }
            }
            if let Some((_, t)) = &best {
                let _ = reader.SetCurrentMediaType(FIRST_VIDEO, None, t);
            }
            let mut cam = Camera::with_reader(reader, mf)?;
            cam.source = Some(source);
            Ok(cam)
        }
    }

    /// Reads a video file like a camera (for tests).
    pub fn open_file(path: &Path) -> Result<Camera, String> {
        let mf = Mf::start()?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &reader_attributes()?)
                .map_err(|e| err("MFCreateSourceReaderFromURL", e))?;
            Camera::with_reader(reader, mf)
        }
    }

    /// Asks the reader for luma-first pictures (NV12), else takes what comes.
    unsafe fn with_reader(reader: IMFSourceReader, mf: Mf) -> Result<Camera, String> {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        reader.SetStreamSelection(FIRST_VIDEO, true).map_err(|e| err("SetStreamSelection", e))?;
        let current = reader.GetCurrentMediaType(FIRST_VIDEO).map_err(|e| err("GetCurrentMediaType", e))?;
        let size = frame_size(&current).ok_or("no picture size")?;
        for subtype in [MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoFormat_RGB32] {
            let Ok(t) = MFCreateMediaType() else { continue };
            let ok = t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_ok()
                && t.SetGUID(&MF_MT_SUBTYPE, &subtype).is_ok()
                && t.SetUINT64(&MF_MT_FRAME_SIZE, ((size.0 as u64) << 32) | size.1 as u64).is_ok();
            if ok && reader.SetCurrentMediaType(FIRST_VIDEO, None, &t).is_ok() {
                break;
            }
        }
        let current = reader.GetCurrentMediaType(FIRST_VIDEO).map_err(|e| err("GetCurrentMediaType", e))?;
        let (width, height) = frame_size(&current).ok_or("no picture size")?;
        let subtype = current.GetGUID(&MF_MT_SUBTYPE).map_err(|e| err("GetGUID", e))?;
        let layout = if subtype == MFVideoFormat_NV12 || subtype == MFVideoFormat_I420 || subtype == MFVideoFormat_IYUV {
            Layout::Planar
        } else if subtype == MFVideoFormat_YUY2 {
            Layout::Yuy2
        } else if subtype == MFVideoFormat_RGB32 || subtype == MFVideoFormat_ARGB32 {
            Layout::Rgb32
        } else {
            return Err(format!("picture format {subtype:?} not supported"));
        };
        let bytes_per_pixel = match layout {
            Layout::Planar => 1,
            Layout::Yuy2 => 2,
            Layout::Rgb32 => 4,
        };
        let default_stride = current
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|v| v as i32)
            .unwrap_or((width * bytes_per_pixel) as i32);
        Ok(Camera { reader, source: None, width, height, layout, default_stride, _mf: mf })
    }

    /// The next picture (waits for it); None at the end of a file.
    pub fn frame(&mut self) -> Result<Option<Gray>, String> {
        unsafe {
            loop {
                let mut flags = 0u32;
                let mut sample: Option<IMFSample> = None;
                self.reader
                    .ReadSample(FIRST_VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .map_err(|e| err("ReadSample", e))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                    return Err("camera stopped".into());
                }
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    if let Ok(t) = self.reader.GetCurrentMediaType(FIRST_VIDEO) {
                        if let Some((w, h)) = frame_size(&t) {
                            (self.width, self.height) = (w, h);
                        }
                        if let Ok(s) = t.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                            self.default_stride = s as i32;
                        }
                    }
                }
                let Some(sample) = sample else { continue };
                return self.to_gray(&sample).map(Some);
            }
        }
    }

    unsafe fn to_gray(&self, sample: &IMFSample) -> Result<Gray, String> {
        let buffer = sample.ConvertToContiguousBuffer().map_err(|e| err("ConvertToContiguousBuffer", e))?;
        let (w, h) = (self.width as usize, self.height as usize);
        // a 2D buffer knows its real row pitch (negative = bottom-up)
        let two_d: Option<IMF2DBuffer> = windows::core::Interface::cast(&buffer).ok();
        let mut first: *mut u8 = std::ptr::null_mut();
        let mut pitch = 0i32;
        let mut locked_2d = false;
        if let Some(b) = &two_d {
            if b.Lock2D(&mut first, &mut pitch).is_ok() {
                locked_2d = true;
            }
        }
        let mut len = 0u32;
        if !locked_2d {
            let mut data: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(|e| err("Lock", e))?;
            pitch = self.default_stride;
            first = if pitch < 0 { data.add((h - 1) * (-pitch) as usize) } else { data };
        }
        let mut px = vec![0u8; w * h];
        let row_bytes = match self.layout {
            Layout::Planar => w,
            Layout::Yuy2 => 2 * w,
            Layout::Rgb32 => 4 * w,
        };
        let enough = locked_2d || (pitch.unsigned_abs() as usize) * (h - 1) + row_bytes <= len as usize;
        if enough {
            for y in 0..h {
                let row = std::slice::from_raw_parts(first.offset(y as isize * pitch as isize), row_bytes);
                let dst = &mut px[y * w..(y + 1) * w];
                match self.layout {
                    Layout::Planar => dst.copy_from_slice(row),
                    Layout::Yuy2 => {
                        for (d, s) in dst.iter_mut().zip(row.chunks_exact(2)) {
                            *d = s[0];
                        }
                    }
                    Layout::Rgb32 => {
                        for (d, s) in dst.iter_mut().zip(row.chunks_exact(4)) {
                            *d = ((29 * s[0] as u32 + 150 * s[1] as u32 + 77 * s[2] as u32) >> 8) as u8;
                        }
                    }
                }
            }
        }
        if locked_2d {
            let _ = two_d.as_ref().unwrap().Unlock2D();
        } else {
            let _ = buffer.Unlock();
        }
        if !enough {
            return Err("picture smaller than expected".into());
        }
        Ok(Gray::new(w, h, px))
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if let Some(s) = &self.source {
            unsafe {
                let _ = s.Shutdown();
            }
        }
    }
}

/// Writes grayscale pictures as an H.264 video (tests: a "camera" without a
/// camera). `fps` pictures per second, all `width` × `height` (even).
pub fn write_test_video(path: &Path, frames: &[Gray], fps: u32) -> Result<(), String> {
    let _mf = Mf::start()?;
    let (w, h) = (frames[0].width as u32, frames[0].height as u32);
    unsafe {
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None)
            .map_err(|e| err("MFCreateSinkWriterFromURL", e))?;
        let size = ((w as u64) << 32) | h as u64;
        let rate = ((fps as u64) << 32) | 1;
        let out = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("type", e))?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| err("type", e))?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 6_000_000).map_err(|e| err("type", e))?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| err("type", e))?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(|e| err("type", e))?;
        out.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(|e| err("type", e))?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(|e| err("type", e))?;
        let stream = writer.AddStream(&out).map_err(|e| err("AddStream", e))?;
        let input = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("type", e))?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| err("type", e))?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| err("type", e))?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, size).map_err(|e| err("type", e))?;
        input.SetUINT64(&MF_MT_FRAME_RATE, rate).map_err(|e| err("type", e))?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(|e| err("type", e))?;
        writer.SetInputMediaType(stream, &input, None).map_err(|e| err("SetInputMediaType", e))?;
        writer.BeginWriting().map_err(|e| err("BeginWriting", e))?;
        let duration = 10_000_000i64 / fps as i64;
        let bytes = (w * h * 3 / 2) as usize;
        for (i, f) in frames.iter().enumerate() {
            let buffer = MFCreateMemoryBuffer(bytes as u32).map_err(|e| err("MFCreateMemoryBuffer", e))?;
            let mut data: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).map_err(|e| err("Lock", e))?;
            let dst = std::slice::from_raw_parts_mut(data, bytes);
            dst[..(w * h) as usize].copy_from_slice(&f.pixels);
            dst[(w * h) as usize..].fill(128);
            buffer.Unlock().map_err(|e| err("Unlock", e))?;
            buffer.SetCurrentLength(bytes as u32).map_err(|e| err("SetCurrentLength", e))?;
            let sample = MFCreateSample().map_err(|e| err("MFCreateSample", e))?;
            sample.AddBuffer(&buffer).map_err(|e| err("AddBuffer", e))?;
            sample.SetSampleTime(i as i64 * duration).map_err(|e| err("SetSampleTime", e))?;
            sample.SetSampleDuration(duration).map_err(|e| err("SetSampleDuration", e))?;
            writer.WriteSample(stream, &sample).map_err(|e| err("WriteSample", e))?;
        }
        writer.Finalize().map_err(|e| err("Finalize", e))?;
    }
    Ok(())
}
