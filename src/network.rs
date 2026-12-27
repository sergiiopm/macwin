//! State of the network, Wi-Fi (with its signal), cable or offline.

use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::{
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces,
    WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, wlan_interface_state_connected,
    wlan_intf_opcode_current_connection,
};
use windows::Win32::Networking::NetworkListManager::{
    INetworkListManager, NLM_CONNECTIVITY_IPV4_INTERNET, NLM_CONNECTIVITY_IPV6_INTERNET,
    NetworkListManager,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum NetStatus {
    #[default]
    Unknown,
    Offline,
    Ethernet,
    /// Quality of the signal, 0-100.
    Wifi(u32),
}

pub struct NetworkMonitor {
    wlan: Option<HANDLE>,
    nlm: Option<INetworkListManager>,
}

impl NetworkMonitor {
    pub fn new() -> Self {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        // Without the Wi-Fi service (a desktop PC on cable) this fails, and that is fine.
        let wlan = (unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) } == 0)
            .then_some(handle);
        let nlm = unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) }.ok();
        Self { wlan, nlm }
    }

    pub fn status(&self) -> NetStatus {
        if let Some(signal) = self.wifi_signal() {
            return NetStatus::Wifi(signal);
        }
        let Some(nlm) = &self.nlm else {
            return NetStatus::Unknown;
        };
        let internet = NLM_CONNECTIVITY_IPV4_INTERNET.0 | NLM_CONNECTIVITY_IPV6_INTERNET.0;
        match unsafe { nlm.GetConnectivity() } {
            Ok(c) if c.0 & internet != 0 => NetStatus::Ethernet,
            Ok(_) => NetStatus::Offline,
            Err(_) => NetStatus::Unknown,
        }
    }

    fn wifi_signal(&self) -> Option<u32> {
        let handle = self.wlan?;
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(handle, None, &mut list) != 0 || list.is_null() {
                return None;
            }
            let count = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), count);
            let mut best = None;
            for item in items {
                if item.isState != wlan_interface_state_connected {
                    continue;
                }
                let mut size = 0u32;
                let mut data: *mut c_void = std::ptr::null_mut();
                if WlanQueryInterface(
                    handle,
                    &item.InterfaceGuid,
                    wlan_intf_opcode_current_connection,
                    None,
                    &mut size,
                    &mut data,
                    None,
                ) == 0
                    && !data.is_null()
                {
                    let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    let signal = attrs.wlanAssociationAttributes.wlanSignalQuality;
                    best = Some(best.map_or(signal, |b: u32| b.max(signal)));
                    WlanFreeMemory(data);
                }
            }
            WlanFreeMemory(list as *const c_void);
            best
        }
    }
}

impl Drop for NetworkMonitor {
    fn drop(&mut self) {
        if let Some(handle) = self.wlan {
            unsafe { WlanCloseHandle(handle, None) };
        }
    }
}
