//! Screens (xcap) and cameras (nokhwa on Media Foundation, or V4L2 on Linux) for Add › Scan a QR code.

use anyhow::{Result, anyhow, bail};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::application::ports::{Frame, Scanner};

pub struct Devices;

fn monitors() -> Result<Vec<xcap::Monitor>> {
    let mut all = xcap::Monitor::all()?;
    all.sort_by_key(|m| !m.is_primary().unwrap_or(false));
    Ok(all)
}

impl Scanner for Devices {
    fn monitors(&self) -> Result<Vec<String>> {
        Ok(monitors()?.iter().enumerate().map(|(i, m)| m.friendly_name().or_else(|_| m.name()).unwrap_or_else(|_| format!("{}", i + 1))).collect())
    }

    fn capture(&self, i: usize) -> Result<Frame> {
        let m = monitors()?.into_iter().nth(i).ok_or_else(|| anyhow!("no such monitor"))?;
        let img = m.capture_image()?;
        Ok(Frame { w: img.width(), h: img.height(), rgba: img.into_raw() })
    }

    fn cameras(&self) -> Result<Vec<String>> {
        #[cfg(windows)]
        let api = nokhwa::utils::ApiBackend::MediaFoundation;
        #[cfg(not(windows))]
        let api = nokhwa::utils::ApiBackend::Video4Linux;
        Ok(nokhwa::query(api)?.iter().map(|c| c.human_name()).collect())
    }

    fn stream(&self, i: usize, stop: &AtomicBool, frame: &mut dyn FnMut(Frame)) -> Result<()> {
        use nokhwa::pixel_format::RgbAFormat;
        use nokhwa::utils::{CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType};
        let denied = |e: &dyn std::fmt::Display| {
            let m = e.to_string();
            // E_ACCESSDENIED: Settings › Privacy › Camera is off for desktop apps; EACCES: not in the video group
            if m.contains("0x80070005") || m.to_lowercase().contains("access is denied") || m.contains("Permission denied") { anyhow!("scan-camera-denied") } else { anyhow!("{m}") }
        };
        if self.cameras()?.len() <= i {
            bail!("scan-no-camera");
        }
        let want = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
        let mut cam = nokhwa::Camera::new(CameraIndex::Index(i as u32), want).map_err(|e| denied(&e))?;
        cam.open_stream().map_err(|e| denied(&e))?;
        while !stop.load(Ordering::Relaxed) {
            let buf = cam.frame().map_err(|e| denied(&e))?;
            let img = if buf.source_frame_format() == FrameFormat::MJPEG {
                image::load_from_memory_with_format(buf.buffer(), image::ImageFormat::Jpeg)?.to_rgba8()
            } else {
                buf.decode_image::<RgbAFormat>()?
            };
            frame(Frame { w: img.width(), h: img.height(), rgba: img.into_raw() });
        }
        cam.stop_stream().ok();
        Ok(())
    }
}
