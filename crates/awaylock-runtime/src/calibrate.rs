//! 校正的執行流程（在 1 公尺校正、在鎖定位置校正）：在背景收集裝置的廣播，結束後存進允許列表。
//! Swift 與 egui 介面共用這裡的邏輯與訊息文字。
//!
//! 在鎖定位置校正時，使用者會帶著裝置走到遠處，所以：
//! - 按下後先倒數 [`awaylock_core::calibration::LOCK_POINT_DELAY`]，讓使用者走到定位，期間的讀數不算。
//! - 校正期間暫停自動鎖定（見 [`pauses_auto_lock`]），否則人還站在那裡，螢幕就先被鎖了。

use crate::config;
use crate::engine::{Shared, SharedState};
use awaylock_core::calibration::{
    LOCK_POINT_MIN_TIME, MAX_CALIBRATION_TIME, MAX_LOCK_POINT_RSSI, MAX_RSSI_AT_1M,
    MIN_LOCK_POINT_RSSI, MIN_READINGS, MIN_RSSI_AT_1M,
};
use awaylock_core::ports::DeviceSource;
use awaylock_core::{Calibration, CalibrationError, CalibrationTarget};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 收集期間多久取一次裝置狀態。
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// 某個裝置的校正進度。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CalibrationStatus {
    /// 等使用者走到定位，`secs_left` 秒後開始收集。
    Waiting { target: CalibrationTarget, secs_left: u64 },
    /// 收集中，`got` 是已收到的廣播次數。
    Running { target: CalibrationTarget, got: usize },
    Done { target: CalibrationTarget, result: Result<f64, CalibrationError> },
}

impl CalibrationStatus {
    /// 等待或收集中。
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Running { .. })
    }

    pub fn target(&self) -> CalibrationTarget {
        match *self {
            Self::Waiting { target, .. } | Self::Running { target, .. } | Self::Done { target, .. } => target,
        }
    }

    /// 給使用者看的訊息。
    pub fn message(&self) -> String {
        use CalibrationTarget::{LockPoint, OneMeter};
        let max = MAX_CALIBRATION_TIME.as_secs();
        match *self {
            Self::Waiting { secs_left, .. } => format!(
                "{secs_left} 秒後開始校正鎖定位置：請帶著裝置走到希望觸發鎖定的位置並停住。\
                 校正期間暫停自動鎖定。"
            ),
            Self::Running { target: OneMeter, got } => format!(
                "校正中：已收到 {got}/{MIN_READINGS} 次訊號，請讓裝置保持在離 Mac 約 1 公尺處（最多 {max} 秒）…"
            ),
            Self::Running { target: LockPoint, got } => format!(
                "校正鎖定位置中：已收到 {got}/{MIN_READINGS} 次訊號，請停在原地約 {} 秒（最多 {max} 秒）…",
                LOCK_POINT_MIN_TIME.as_secs()
            ),
            Self::Done { target: OneMeter, result } => one_meter_result(result),
            Self::Done { target: LockPoint, result } => lock_point_result(result),
        }
    }
}

fn one_meter_result(result: Result<f64, CalibrationError>) -> String {
    let max = MAX_CALIBRATION_TIME.as_secs();
    match result {
        Ok(_) => "已校正：目前位置視為 1 公尺。".into(),
        Err(CalibrationError::NotEnoughReadings { got: 0 }) => {
            "校正失敗：沒有收到這個裝置的訊號，請確認藍牙已開啟、裝置在附近後再試。".into()
        }
        Err(CalibrationError::NotEnoughReadings { got }) => format!(
            "校正失敗：{max} 秒內只收到 {got} 次訊號（需要 {MIN_READINGS} 次）。\
             iPhone 鎖定時很少發送藍牙訊號，請解鎖並保持螢幕亮著再試。"
        ),
        Err(CalibrationError::OutOfRange { rssi }) if rssi < MIN_RSSI_AT_1M => {
            "校正失敗：訊號太弱，不像在 1 公尺處。請把裝置拿近到約 1 公尺後再試。".into()
        }
        Err(CalibrationError::OutOfRange { rssi }) if rssi > MAX_RSSI_AT_1M => {
            "校正失敗：訊號太強，裝置可能太靠近 Mac。請拉開到約 1 公尺後再試。".into()
        }
        Err(CalibrationError::OutOfRange { .. }) => "校正失敗，請再試一次。".into(),
    }
}

fn lock_point_result(result: Result<f64, CalibrationError>) -> String {
    let max = MAX_CALIBRATION_TIME.as_secs();
    match result {
        Ok(_) => "已設定鎖定位置：裝置離開到那個位置，就會鎖定螢幕（不再依離開距離判斷）。".into(),
        Err(CalibrationError::NotEnoughReadings { got: 0 }) => {
            "校正失敗：在鎖定位置收不到這個裝置的訊號，位置可能太遠，請選近一點的位置再試。".into()
        }
        Err(CalibrationError::NotEnoughReadings { got }) => format!(
            "校正失敗：{max} 秒內只收到 {got} 次訊號（需要 {MIN_READINGS} 次）。\
             iPhone 鎖定時很少發送藍牙訊號，請解鎖並保持螢幕亮著，或選近一點的位置再試。"
        ),
        Err(CalibrationError::OutOfRange { rssi }) if rssi > MAX_LOCK_POINT_RSSI => {
            "校正失敗：訊號太強，這個位置離 Mac 太近，稍微移動就會鎖定。請走遠一點再試。".into()
        }
        Err(CalibrationError::OutOfRange { rssi }) if rssi < MIN_LOCK_POINT_RSSI => {
            "校正失敗：訊號太弱，已接近收不到的邊緣。請選近一點的位置再試。".into()
        }
        Err(CalibrationError::OutOfRange { .. }) => "校正失敗，請再試一次。".into(),
    }
}

/// 是否有裝置正在校正鎖定位置（此時暫停自動鎖定）。
pub fn pauses_auto_lock(st: &SharedState) -> bool {
    st.calibrations.values().any(|s| s.is_running() && s.target() == CalibrationTarget::LockPoint)
}

/// 開始校正的結果（數值即 C 介面的回傳碼）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum StartResult {
    Started = 0,
    /// 不在允許列表中。
    NotAllowed = 1,
    /// 最近沒收到這個裝置的廣播。
    NotSeen = 2,
    /// 這個裝置已經在校正中。
    AlreadyRunning = 3,
}

/// 收集的時間設定。
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// 按下後等多久才開始收集。
    pub delay: Duration,
    pub min_time: Duration,
    pub max_time: Duration,
    /// 多久取一次裝置狀態。
    pub interval: Duration,
}

impl Timing {
    pub fn for_target(target: CalibrationTarget) -> Self {
        Self { delay: target.delay(), min_time: target.min_time(), max_time: target.max_time(), interval: POLL_INTERVAL }
    }
}

/// 開始校正：先檢查，再在背景執行緒收集廣播（見 [`collect`]）。
pub fn start(shared: &Shared, source: &Arc<dyn DeviceSource>, id: &str, target: CalibrationTarget) -> StartResult {
    let result = begin(shared, source.as_ref(), id, target);
    if result == StartResult::Started {
        let (shared, source, id) = (shared.clone(), source.clone(), id.to_string());
        std::thread::Builder::new()
            .name("awaylock-calibrate".into())
            .spawn(move || {
                let cal = collect(&shared, source.as_ref(), &id, target, Timing::for_target(target));
                finish(&shared, &id, &cal);
            })
            .expect("spawn calibration thread");
    }
    result
}

/// 檢查能否開始校正；可以就把狀態設為進行中。
pub fn begin(shared: &Shared, source: &dyn DeviceSource, id: &str, target: CalibrationTarget) -> StartResult {
    let devices = source.snapshot();
    let mut st = shared.lock().unwrap();
    if !st.allowlist.contains(id) {
        return StartResult::NotAllowed;
    }
    if st.calibrations.get(id).is_some_and(CalibrationStatus::is_running) {
        return StartResult::AlreadyRunning;
    }
    let stale = st.monitor.config().stale_after;
    if devices.get(id).is_none_or(|d| Instant::now().saturating_duration_since(d.last_seen) >= stale) {
        // 記下結果，讓介面顯示「沒有收到訊號」的提示
        let result = Err(CalibrationError::NotEnoughReadings { got: 0 });
        st.calibrations.insert(id.to_string(), CalibrationStatus::Done { target, result });
        return StartResult::NotSeen;
    }
    let delay = target.delay();
    let status = if delay.is_zero() {
        CalibrationStatus::Running { target, got: 0 }
    } else {
        CalibrationStatus::Waiting { target, secs_left: delay.as_secs() }
    };
    st.calibrations.insert(id.to_string(), status);
    StartResult::Started
}

/// 先等 `timing.delay`，再每 `timing.interval` 取一次裝置狀態，記錄之後的每一次廣播並更新進度。
/// 收滿 `min_time` 且廣播次數足夠，或到了 `max_time` 就停止；期間被取消（重設、移除）也會提早停止。
pub fn collect(
    shared: &Shared,
    source: &dyn DeviceSource,
    id: &str,
    target: CalibrationTarget,
    timing: Timing,
) -> Calibration {
    let collect_from = Instant::now() + timing.delay;
    let mut cal = Calibration::new(target, collect_from);
    loop {
        let now = Instant::now();
        let collecting = now >= collect_from;
        if collecting {
            if let Some(d) = source.snapshot().get(id) {
                cal.observe(d);
            }
        }
        {
            let mut st = shared.lock().unwrap();
            match st.calibrations.get_mut(id) {
                Some(s) if s.is_running() => {
                    *s = if collecting {
                        CalibrationStatus::Running { target, got: cal.readings() }
                    } else {
                        let left = collect_from.saturating_duration_since(now);
                        CalibrationStatus::Waiting { target, secs_left: left.as_secs_f64().ceil() as u64 }
                    };
                }
                _ => return cal, // 已取消
            }
        }
        if collecting && cal.is_complete(now, timing.min_time, timing.max_time) {
            return cal;
        }
        std::thread::sleep(timing.interval);
    }
}

/// 結束校正：成功就存進允許列表。期間若已取消（重設或移除裝置）則不套用。
pub fn finish(shared: &Shared, id: &str, cal: &Calibration) {
    let mut st = shared.lock().unwrap();
    if !st.calibrations.get(id).is_some_and(CalibrationStatus::is_running) {
        return;
    }
    let target = cal.target();
    let result = cal.finish();
    if let Ok(rssi) = result {
        let changed = match target {
            CalibrationTarget::OneMeter => st.allowlist.set_calibration(id, Some(rssi)),
            CalibrationTarget::LockPoint => st.allowlist.set_lock_point(id, Some(rssi)),
        };
        if changed {
            config::save_allowlist(&st.allowlist);
        }
    }
    if target == CalibrationTarget::LockPoint {
        // 使用者剛從遠處走回來：不要把校正期間的離開算進去
        st.monitor.forgive_misses();
    }
    st.calibrations.insert(id.to_string(), CalibrationStatus::Done { target, result });
}

/// 清除裝置某一種校正的值與訊息（進行中的校正也會被取消、不再套用）。
pub fn reset(shared: &Shared, id: &str, target: CalibrationTarget) {
    let mut st = shared.lock().unwrap();
    if st.calibrations.get(id).is_some_and(|s| s.is_running() || s.target() == target) {
        st.calibrations.remove(id);
    }
    let Some(a) = st.allowlist.get(id) else { return };
    let has_value = match target {
        CalibrationTarget::OneMeter => a.rssi_at_1m.is_some(),
        CalibrationTarget::LockPoint => a.lock_rssi.is_some(),
    };
    if has_value {
        match target {
            CalibrationTarget::OneMeter => st.allowlist.set_calibration(id, None),
            CalibrationTarget::LockPoint => st.allowlist.set_lock_point(id, None),
        };
        config::save_allowlist(&st.allowlist);
    }
}
