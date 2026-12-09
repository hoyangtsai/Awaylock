//! 查詢電腦目前是否處於鎖定狀態（輪詢）。

use awaylock_core::ports::LockStateProbe;

pub struct SystemLockProbe;

#[cfg(target_os = "macos")]
impl LockStateProbe for SystemLockProbe {
    fn is_locked(&self) -> bool {
        use core_foundation::base::{CFType, TCFType};
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
        use core_foundation::string::CFString;

        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
        }

        // SAFETY: 回傳的是 Create 規則的 CFDictionary（呼叫端擁有），或 NULL。
        unsafe {
            let raw = CGSessionCopyCurrentDictionary();
            if raw.is_null() {
                return false;
            }
            let dict: CFDictionary<CFString, CFType> = CFDictionary::wrap_under_create_rule(raw);
            let key = CFString::from_static_string("CGSSessionScreenIsLocked");
            dict.find(&key)
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from)
                .unwrap_or(false)
        }
    }
}

#[cfg(target_os = "linux")]
impl LockStateProbe for SystemLockProbe {
    fn is_locked(&self) -> bool {
        let session = std::env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".into());
        std::process::Command::new("loginctl")
            .args(["show-session", &session, "-p", "LockedHint", "--value"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "yes")
            .unwrap_or(false)
    }
}

#[cfg(windows)]
impl LockStateProbe for SystemLockProbe {
    fn is_locked(&self) -> bool {
        use windows_sys::Win32::System::RemoteDesktop::{
            WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
            WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
        };

        // 查詢目前工作階段的 SessionFlags。注意 Windows 7 / Server 2008 R2
        // 的旗標值是相反的（已知的系統錯誤）；這裡以 Windows 10 以上為準。
        // SAFETY: 成功時 buf 指向系統配置的 WTSINFOEXW，用完以 WTSFreeMemory 釋放。
        unsafe {
            let mut buf = std::ptr::null_mut();
            let mut len = 0u32;
            let ok = WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buf,
                &mut len,
            );
            if ok == 0 || buf.is_null() {
                return false;
            }
            let locked = if (len as usize) >= std::mem::size_of::<WTSINFOEXW>() {
                let info = &*(buf as *const WTSINFOEXW);
                info.Level == 1
                    && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
            } else {
                false
            };
            WTSFreeMemory(buf.cast());
            locked
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl LockStateProbe for SystemLockProbe {
    fn is_locked(&self) -> bool {
        false
    }
}
