//! 与界面框架无关的布局尺寸；偏好校验、视图和宿主窗口共用。

/// 固定布局尺寸。
pub mod size {
    pub const PLAY_BAR: f32 = 104.0;
    pub const PLAY_BAR_MIN: f32 = 80.0;
    pub const PLAY_BAR_MAX: f32 = 160.0;
    pub const NAV_DEFAULT: f32 = 240.0;
    pub const NAV_MIN: f32 = 208.0;
    pub const NAV_MAX: f32 = 320.0;
    pub const INSPECTOR_DEFAULT: f32 = 296.0;
    pub const INSPECTOR_MIN: f32 = 232.0;
    pub const INSPECTOR_MAX: f32 = 380.0;
    /// 窗口最小尺寸；面板内容都按这个下限排版，保证不溢出。
    pub const MIN_WINDOW: [f32; 2] = [1040.0, 640.0];
}
