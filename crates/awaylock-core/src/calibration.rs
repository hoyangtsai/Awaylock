//! 校正：收集裝置在一段時間內的每一次廣播，取第 [`RSSI_PERCENTILE`] 百分位數（與平滑訊號一致）。
//!
//! 兩種校正（見 [`CalibrationTarget`]）：
//! - 在 1 公尺校正：結果當成該裝置 1 公尺處的 RSSI，用來換算距離與門檻。
//! - 在鎖定位置校正：使用者站在希望觸發鎖定的位置，結果直接當成該裝置的離開門檻，
//!   完全不經過距離模型，所以環境係數、發射功率的誤差都不影響。
//!
//! 直接收集原始樣本（同一次廣播的重複回報已合併），不依賴距離用的平滑視窗：
//! iPhone 鎖定時約 2 秒才廣播一次，視窗在樣本有效期限內根本填不滿。
//! 結果還要落在合理範圍內，避免在錯誤的位置校正後，鎖定門檻永遠不會觸發或太容易觸發。

use crate::device::{percentile, NearbyDevice, RSSI_PERCENTILE};
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// 在 1 公尺校正：至少收集多久（即使樣本已經夠了，也多收一點來平均掉衰落）。
pub const MIN_CALIBRATION_TIME: Duration = Duration::from_secs(6);
/// 最多收集多久；廣播稀疏的裝置會一直收到這個時間。
pub const MAX_CALIBRATION_TIME: Duration = Duration::from_secs(30);
/// 至少要有幾次廣播才算數。
pub const MIN_READINGS: usize = 6;
/// 1 公尺處 RSSI 的合理範圍（dBm）。超出範圍多半是裝置不在 1 公尺處。
pub const MIN_RSSI_AT_1M: i32 = -70;
pub const MAX_RSSI_AT_1M: i32 = -35;

/// 在鎖定位置校正：按下後等多久才開始收集，讓使用者走到想要鎖定的位置。
pub const LOCK_POINT_DELAY: Duration = Duration::from_secs(10);
/// 在鎖定位置校正：至少收集多久。使用者站在遠處看不到畫面，收久一點讓結果穩定，
/// 總時間固定，使用者也比較容易知道何時可以回來。
pub const LOCK_POINT_MIN_TIME: Duration = Duration::from_secs(20);
/// 鎖定位置 RSSI 的合理範圍（dBm）。太強表示離 Mac 太近（稍微移動就會鎖定），
/// 太弱則接近收不到訊號的邊緣（訊號斷斷續續，門檻沒有意義）。
pub const MIN_LOCK_POINT_RSSI: i32 = -95;
pub const MAX_LOCK_POINT_RSSI: i32 = -50;
/// 鎖定門檻比鎖定位置量到的訊號強多少（dB）。
/// 門檻剛好等於量到的值時，站在那個位置的訊號會在門檻上下跳動，只有一半的檢查算離開；
/// 加一點餘裕，讓站在那個位置就確實會鎖定。
pub const LOCK_POINT_MARGIN_DB: f64 = 2.0;

/// 由鎖定位置量到的 RSSI（dBm）換算離開門檻（dBm）。
pub fn lock_point_threshold(lock_rssi: f64) -> i32 {
    (lock_rssi + LOCK_POINT_MARGIN_DB).round() as i32
}

/// 要校正的是什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalibrationTarget {
    /// 在 1 公尺校正：裝置在離 Mac 約 1 公尺處。
    OneMeter,
    /// 在鎖定位置校正：裝置在希望觸發鎖定的位置。
    LockPoint,
}

impl CalibrationTarget {
    /// 按下後等多久才開始收集。
    pub fn delay(self) -> Duration {
        match self {
            Self::OneMeter => Duration::ZERO,
            Self::LockPoint => LOCK_POINT_DELAY,
        }
    }

    pub fn min_time(self) -> Duration {
        match self {
            Self::OneMeter => MIN_CALIBRATION_TIME,
            Self::LockPoint => LOCK_POINT_MIN_TIME,
        }
    }

    pub fn max_time(self) -> Duration {
        MAX_CALIBRATION_TIME
    }

    /// 結果的合理範圍（dBm）。
    pub fn valid_range(self) -> RangeInclusive<i32> {
        match self {
            Self::OneMeter => MIN_RSSI_AT_1M..=MAX_RSSI_AT_1M,
            Self::LockPoint => MIN_LOCK_POINT_RSSI..=MAX_LOCK_POINT_RSSI,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CalibrationError {
    /// 收到的廣播不夠。
    NotEnoughReadings { got: usize },
    /// 量到的值不在合理範圍內（見 [`CalibrationTarget::valid_range`]）。
    OutOfRange { rssi: i32 },
}

/// 收集校正樣本。
#[derive(Debug)]
pub struct Calibration {
    target: CalibrationTarget,
    started: Instant,
    samples: Vec<i32>,
    last: Option<Instant>,
}

impl Calibration {
    /// `started` 是開始收集的時間；之前收到的廣播不算（在鎖定位置校正時是按下後再等一段時間）。
    pub fn new(target: CalibrationTarget, started: Instant) -> Self {
        Self { target, started, samples: Vec::new(), last: None }
    }

    pub fn target(&self) -> CalibrationTarget {
        self.target
    }

    /// 記錄裝置的最新樣本：開始收集之後收到的每一次廣播記一筆。
    /// 同一次廣播稍後又被回報為更強的值時，改寫剛記下的那一筆。
    pub fn observe(&mut self, device: &NearbyDevice) {
        let Some((at, rssi)) = device.latest_sample() else { return };
        if at < self.started {
            return;
        }
        if self.last == Some(at) {
            if let Some(v) = self.samples.last_mut() {
                *v = rssi;
            }
        } else {
            self.last = Some(at);
            self.samples.push(rssi);
        }
    }

    pub fn readings(&self) -> usize {
        self.samples.len()
    }

    /// 是否可以結束收集：收滿最短時間且樣本足夠，或已到最長時間。
    pub fn is_complete(&self, now: Instant, min_time: Duration, max_time: Duration) -> bool {
        let elapsed = now.saturating_duration_since(self.started);
        elapsed >= max_time || (elapsed >= min_time && self.readings() >= MIN_READINGS)
    }

    /// 結束收集，回傳量到的 RSSI（dBm）：1 公尺處的 RSSI，或鎖定位置的 RSSI。
    pub fn finish(&self) -> Result<f64, CalibrationError> {
        if self.samples.len() < MIN_READINGS {
            return Err(CalibrationError::NotEnoughReadings { got: self.samples.len() });
        }
        let m = percentile(self.samples.iter().copied(), RSSI_PERCENTILE)
            .expect("已確認有足夠樣本");
        let rounded = m.round() as i32;
        if !self.target.valid_range().contains(&rounded) {
            return Err(CalibrationError::OutOfRange { rssi: rounded });
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 模擬每隔 `gap` 一次廣播（每次廣播重複回報兩次），每次都讓校正取樣兩次。
    fn feed(rssis: &[i32], gap: Duration) -> Calibration {
        feed_for(CalibrationTarget::OneMeter, rssis, gap)
    }

    fn feed_for(target: CalibrationTarget, rssis: &[i32], gap: Duration) -> Calibration {
        let t0 = Instant::now();
        let mut cal = Calibration::new(target, t0);
        let mut d: Option<NearbyDevice> = None;
        for (i, &r) in rssis.iter().enumerate() {
            let t = t0 + gap * (i as u32 + 1);
            match d.as_mut() {
                Some(d) => d.update(r, None, true, t),
                None => d = Some(NearbyDevice::new("x".into(), None, r, true, t)),
            }
            let dev = d.as_mut().unwrap();
            dev.update(r - 3, None, true, t + Duration::from_millis(1)); // 重複回報，較弱
            cal.observe(dev);
            cal.observe(dev);
        }
        cal
    }

    #[test]
    fn steady_signal_gives_its_value() {
        let cal = feed(&[-61; 10], Duration::from_millis(300));
        assert_eq!(cal.readings(), 10);
        assert_eq!(cal.finish(), Ok(-61.0));
    }

    #[test]
    fn slow_advertiser_still_calibrates() {
        // 鎖定的 iPhone：約 2 秒才廣播一次。視窗永遠填不滿，但每次廣播都算一筆
        let cal = feed(&[-61, -64, -60, -61, -65, -58, -61, -62, -61], Duration::from_secs(2));
        assert_eq!(cal.readings(), 9);
        assert_eq!(cal.finish(), Ok(-61.0));
    }

    #[test]
    fn fades_do_not_drag_the_result() {
        let mut rssis = vec![-50; 12];
        for i in (1..12).step_by(4) {
            rssis[i] = -78;
        }
        assert_eq!(feed(&rssis, Duration::from_millis(300)).finish(), Ok(-50.0));
    }

    #[test]
    fn stronger_duplicate_replaces_the_recorded_value() {
        let t0 = Instant::now();
        let mut cal = Calibration::new(CalibrationTarget::OneMeter, t0);
        let mut d = NearbyDevice::new("x".into(), None, -70, true, t0);
        cal.observe(&d);
        d.update(-60, None, true, t0 + Duration::from_millis(1));
        cal.observe(&d);
        assert_eq!(cal.readings(), 1);
        assert_eq!(cal.samples, vec![-60]);
    }

    #[test]
    fn samples_from_before_the_press_are_ignored() {
        let t0 = Instant::now();
        let d = NearbyDevice::new("x".into(), None, -60, true, t0);
        let mut cal = Calibration::new(CalibrationTarget::OneMeter, t0 + Duration::from_millis(500));
        cal.observe(&d);
        assert_eq!(cal.readings(), 0);
    }

    #[test]
    fn completes_after_min_time_with_enough_samples_or_at_max_time() {
        let (min, max) = (Duration::from_secs(6), Duration::from_secs(30));
        let few = feed(&[-61; 3], Duration::from_secs(2));
        let many = feed(&[-61; 10], Duration::from_millis(300));
        let t0 = many.started;
        assert!(!many.is_complete(t0 + Duration::from_secs(5), min, max));
        assert!(many.is_complete(t0 + Duration::from_secs(6), min, max));
        assert!(!few.is_complete(few.started + Duration::from_secs(10), min, max));
        assert!(few.is_complete(few.started + max, min, max));
    }

    #[test]
    fn too_far_is_rejected() {
        // 在 5 公尺外按下：存下去會讓門檻低到永遠不會鎖定
        let cal = feed(&[-80; 10], Duration::from_millis(300));
        assert_eq!(cal.finish(), Err(CalibrationError::OutOfRange { rssi: -80 }));
    }

    #[test]
    fn touching_the_mac_is_rejected() {
        let cal = feed(&[-30; 10], Duration::from_millis(300));
        assert_eq!(cal.finish(), Err(CalibrationError::OutOfRange { rssi: -30 }));
    }

    #[test]
    fn too_few_readings_is_rejected() {
        let cal = feed(&[-61; 4], Duration::from_secs(2));
        assert_eq!(cal.finish(), Err(CalibrationError::NotEnoughReadings { got: 4 }));
    }

    #[test]
    fn result_leans_toward_stronger_readings_like_the_smoothed_signal() {
        // 與距離用的平滑訊號取同一個百分位數，校正值與之後比對的訊號才一致
        let cal = feed(&[-60, -60, -60, -60, -70, -70, -70, -70], Duration::from_millis(300));
        assert_eq!(cal.finish(), Ok(-60.0));
    }

    #[test]
    fn lock_point_accepts_far_signals() {
        let lp = CalibrationTarget::LockPoint;
        // 1 公尺校正會拒絕 -78，在鎖定位置校正則是合理的值
        assert_eq!(feed_for(lp, &[-78; 10], Duration::from_millis(300)).finish(), Ok(-78.0));
        assert_eq!(
            feed_for(lp, &[-45; 10], Duration::from_millis(300)).finish(),
            Err(CalibrationError::OutOfRange { rssi: -45 })
        );
        assert_eq!(
            feed_for(lp, &[-98; 10], Duration::from_millis(300)).finish(),
            Err(CalibrationError::OutOfRange { rssi: -98 })
        );
    }

    #[test]
    fn lock_point_threshold_adds_margin() {
        // 量到 -78：門檻 -76，站在那裡（-78）就低於門檻
        assert_eq!(lock_point_threshold(-78.0), -76);
        assert_eq!(lock_point_threshold(-77.6), -76);
    }

    #[test]
    fn lock_point_waits_before_collecting() {
        let lp = CalibrationTarget::LockPoint;
        assert_eq!(lp.delay(), LOCK_POINT_DELAY);
        assert_eq!(CalibrationTarget::OneMeter.delay(), Duration::ZERO);
        // 收集從延遲之後開始：等待期間收到的廣播（人還在走）不算
        let t0 = Instant::now();
        let d = NearbyDevice::new("x".into(), None, -60, true, t0 + Duration::from_secs(3));
        let mut cal = Calibration::new(lp, t0 + lp.delay());
        cal.observe(&d);
        assert_eq!(cal.readings(), 0);
        assert!(!cal.is_complete(t0 + Duration::from_secs(25), lp.min_time(), lp.max_time()));
    }
}
