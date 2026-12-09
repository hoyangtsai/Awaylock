//! 鎖定螢幕。

use awaylock_core::ports::ScreenLocker;
use std::io;
#[cfg(not(windows))]
use std::process::Command;

pub struct SystemLocker;

impl ScreenLocker for SystemLocker {
    #[cfg(target_os = "macos")]
    fn lock(&self) -> io::Result<()> {
        // 讓顯示器休眠；搭配「需要密碼：立即」即等同鎖定
        Command::new("/usr/bin/pmset").arg("displaysleepnow").status().map(|_| ())
    }

    #[cfg(target_os = "linux")]
    fn lock(&self) -> io::Result<()> {
        Command::new("loginctl").arg("lock-session").status().map(|_| ())
    }

    #[cfg(windows)]
    fn lock(&self) -> io::Result<()> {
        use windows_sys::Win32::System::Shutdown::LockWorkStation;

        // LockWorkStation 是非同步的：回傳成功只代表已送出鎖定要求，
        // 實際是否鎖上由 lockstate 輪詢確認。
        // SAFETY: 無參數的 Win32 呼叫；只能在互動式桌面的程序中成功。
        if unsafe { LockWorkStation() } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    fn lock(&self) -> io::Result<()> {
        let _ = Command::new("true");
        Err(io::Error::new(io::ErrorKind::Unsupported, "此平台尚未支援"))
    }
}
