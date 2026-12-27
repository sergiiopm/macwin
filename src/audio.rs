//! Volume of the default speaker. Windows tells us about each change (media keys,
//! mixer, switching to headphones…), so there is no need to poll.

use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::{PCWSTR, Result, implement};

/// The volume or the mute has changed.
pub const WM_AUDIO_CHANGED: u32 = WM_APP + 2;
/// The default output device has changed.
pub const WM_AUDIO_DEVICE: u32 = WM_APP + 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct VolumeStatus {
    pub level: f32,
    pub muted: bool,
}

fn post(hwnd: isize, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    hwnd: isize,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        post(self.hwnd, WM_AUDIO_CHANGED);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceCallback {
    hwnd: isize,
}

impl IMMNotificationClient_Impl for DeviceCallback_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eConsole {
            post(self.hwnd, WM_AUDIO_DEVICE);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

pub struct AudioMonitor {
    enumerator: IMMDeviceEnumerator,
    endpoint: Option<IAudioEndpointVolume>,
    volume_cb: IAudioEndpointVolumeCallback,
    device_cb: IMMNotificationClient,
}

impl AudioMonitor {
    pub fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device_cb: IMMNotificationClient = DeviceCallback { hwnd: hwnd.0 as isize }.into();
            enumerator.RegisterEndpointNotificationCallback(&device_cb)?;
            let volume_cb: IAudioEndpointVolumeCallback =
                VolumeCallback { hwnd: hwnd.0 as isize }.into();
            let mut monitor = Self { enumerator, endpoint: None, volume_cb, device_cb };
            monitor.refresh_device();
            Ok(monitor)
        }
    }

    /// Attaches again to the default speaker (after a change of device).
    pub fn refresh_device(&mut self) {
        unsafe {
            if let Some(old) = self.endpoint.take() {
                let _ = old.UnregisterControlChangeNotify(&self.volume_cb);
            }
            let endpoint = (|| -> Result<IAudioEndpointVolume> {
                let device = self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
                let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
                endpoint.RegisterControlChangeNotify(&self.volume_cb)?;
                Ok(endpoint)
            })();
            self.endpoint = endpoint.ok();
        }
    }

    pub fn status(&self) -> Option<VolumeStatus> {
        let endpoint = self.endpoint.as_ref()?;
        unsafe {
            Some(VolumeStatus {
                level: endpoint.GetMasterVolumeLevelScalar().ok()?,
                muted: endpoint.GetMute().ok()?.as_bool(),
            })
        }
    }

    /// Turns the volume up or down (delta between -1 and 1). Turning it up unmutes.
    pub fn step(&self, delta: f32) {
        let Some(endpoint) = &self.endpoint else {
            return;
        };
        unsafe {
            let Ok(level) = endpoint.GetMasterVolumeLevelScalar() else {
                return;
            };
            let _ = endpoint.SetMasterVolumeLevelScalar(
                (level + delta).clamp(0.0, 1.0),
                std::ptr::null(),
            );
            if delta > 0.0 {
                let _ = endpoint.SetMute(false, std::ptr::null());
            }
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        unsafe {
            if let Some(endpoint) = self.endpoint.take() {
                let _ = endpoint.UnregisterControlChangeNotify(&self.volume_cb);
            }
            let _ = self.enumerator.UnregisterEndpointNotificationCallback(&self.device_cb);
        }
    }
}
