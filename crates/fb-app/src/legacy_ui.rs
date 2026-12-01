//! eframe/egui 默认壳：持有 `UiState` 与旧有的落盘/重绘时序。
//!
//! 后端状态、worker 和设置都在 [`App`](crate::App) 里；这里只负责把模型换进
//! `UiState`、drain 界面专属通道，并保留旧版行为。

use std::{error::Error, time::Duration};

use fb_core::PlaybackStatus as CoreStatus;
use fb_ui::{UiAction, UiModel, UiState, egui};

use crate::{
    App, Dirs, create_media_controls, exchange_model, plugin_should_request_now, should_send_eq,
    tray,
};

pub(crate) struct LegacyShell {
    app: App,
    state: UiState,
    /// `state` 内部那份模型对应的 snapshot 版本。
    state_model_generation: u64,
    /// 偏好变了但还没落盘（拖动过程中先攒着）。
    pending_ui_save: bool,
    /// EQ 参数变了，等指针松开后一次性应用。
    eq_dirty: bool,
}

impl LegacyShell {
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let dirs = Dirs::resolve()?;
        let mut app = App::new(&dirs)?;
        app.attach_media_controls(create_media_controls(cc));
        app.attach_tray();

        let ui_prefs = app.settings.ui.clone();
        let mut state = UiState::new(&cc.egui_ctx, UiModel::default(), ui_prefs);
        app.startup();
        let mut state_model_generation = 0;
        exchange_model(
            &mut state,
            &mut app.model,
            &mut app.model_generation,
            &mut state_model_generation,
        );
        Ok(Self {
            app,
            state,
            state_model_generation,
            pending_ui_save: false,
            eq_dirty: false,
        })
    }

    /// 界面偏好变了就记下来，松手后再落盘，避免拖动分栏时每帧写文件。
    fn persist_ui_preferences(&mut self, ctx: &egui::Context) {
        let change = self
            .app
            .accept_ui_preferences(self.state.preferences().clone());
        if change.changed {
            self.pending_ui_save = true;
            if change.replaygain {
                self.app.apply_effective_volume();
            }
            if change.eq {
                // 拖动滑块时只记脏，等松手再重建音频 EQ。
                self.eq_dirty = true;
            }
        }

        let pointer_down = ctx.input(|input| input.pointer.any_down());
        if self.pending_ui_save && !pointer_down {
            self.pending_ui_save = false;
            if let Err(err) = self.app.settings.save(&self.app.settings_path) {
                self.app.status = Some(format!("设置保存失败：{err}"));
            }
        }
        if should_send_eq(self.eq_dirty, pointer_down) {
            self.app.send_eq();
            self.eq_dirty = false;
        }
    }

    fn poll_tray(&mut self, ctx: &egui::Context) {
        let mut commands = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = &self.app.tray_rx {
            loop {
                match receiver.try_recv() {
                    Ok(command) => commands.push(command),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.app.tray_rx = None;
            self.app.tray_handle = None;
            self.app.tray_last_state = None;
        }
        for command in commands {
            match command {
                tray::TrayCommand::TogglePlay => self.app.handle_action(UiAction::TogglePlay),
                tray::TrayCommand::Next => self.app.handle_action(UiAction::Next),
                tray::TrayCommand::Previous => self.app.handle_action(UiAction::Previous),
                tray::TrayCommand::Stop => self.app.handle_action(UiAction::Stop),
                tray::TrayCommand::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
                tray::TrayCommand::Quit => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn sync_tray(&mut self) {
        let Some(handle) = &self.app.tray_handle else {
            return;
        };
        let state = tray::tray_state_from_playback(&self.app.playback.snapshot());
        if self.app.tray_last_state.as_ref() != Some(&state) {
            tray::update(handle, state.clone());
            self.app.tray_last_state = Some(state);
        }
    }
}

impl eframe::App for LegacyShell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 在下一帧的布局开始前切换主题，避免内置控件配色落后一帧。
        if ctx.theme() != self.state.theme() {
            ctx.set_theme(self.state.theme());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let plugin_changed = self.app.poll_plugins();
        self.poll_tray(ui.ctx());
        self.app.poll_audio();
        self.app.poll_scan();
        self.app.poll_convert();
        self.app.poll_remote();
        self.app.poll_media();
        self.app.update_position();

        let actions = self.state.ui(ui);
        for action in actions {
            self.app.handle_action(action);
        }
        self.app.sync_model();
        exchange_model(
            &mut self.state,
            &mut self.app.model,
            &mut self.app.model_generation,
            &mut self.state_model_generation,
        );
        self.sync_tray();
        if plugin_should_request_now(plugin_changed) {
            // 本帧绘制用的还是 set_model 前的旧模型，事件到达时立即补一帧显示结果。
            ui.ctx().request_repaint();
        }
        self.app.sync_media_controls();
        self.persist_ui_preferences(ui.ctx());

        if self.app.playback.status() == CoreStatus::Playing
            || self.app.scan_rx.is_some()
            || self.app.remote_view.loading
            || self.app.remote_downloading.is_some()
            || self.app.plugin_loading
            || self.app.plugin_busy
            || self.app.convert_rx.is_some()
            || self.app.tray_rx.is_some()
        {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use fb_core::TrackId;
    use fb_library::{LibrarySnapshot, TrackRecord};

    use super::*;

    fn track(id: &str) -> TrackRecord {
        TrackRecord {
            id: TrackId::new(id),
            path: format!("/music/{id}.flac").into(),
            title: id.to_owned(),
            artist: None,
            album: None,
            album_artist: None,
            track_no: None,
            disc_no: None,
            year: None,
            duration: None,
            format: "FLAC".into(),
            size: 0,
            modified: None,
            rating: 0,
            cover_hash: None,
            rg_track_gain: None,
            rg_track_peak: None,
            rg_album_gain: None,
            rg_album_peak: None,
        }
    }

    fn snapshot(tracks: Vec<TrackRecord>) -> LibrarySnapshot {
        LibrarySnapshot {
            tracks,
            albums: Vec::new(),
            playlists: Vec::new(),
            autoplaylists: Vec::new(),
        }
    }

    /// 走真实的 `App::sync_model` + LegacyShell 交换路径，确认模型不会跨帧回魂。
    #[test]
    fn legacy_shell_keeps_model_in_sync_across_frames() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: temp.path().join("config"),
            data: temp.path().join("data"),
        };
        fs::create_dir_all(&dirs.config).unwrap();
        fs::create_dir_all(&dirs.data).unwrap();
        let app = App::new(&dirs).unwrap();
        let ctx = egui::Context::default();
        let mut shell = LegacyShell {
            state: UiState::new(&ctx, UiModel::default(), app.settings.ui.clone()),
            app,
            state_model_generation: 0,
            pending_ui_save: false,
            eq_dirty: false,
        };
        exchange_model(
            &mut shell.state,
            &mut shell.app.model,
            &mut shell.app.model_generation,
            &mut shell.state_model_generation,
        );

        let frame = |shell: &mut LegacyShell| {
            shell.app.sync_model();
            exchange_model(
                &mut shell.state,
                &mut shell.app.model,
                &mut shell.app.model_generation,
                &mut shell.state_model_generation,
            );
        };

        shell.app.snapshot = snapshot(vec![track("a"), track("b")]);
        shell.app.snapshot_generation += 1;
        for _ in 0..4 {
            frame(&mut shell);
            assert_eq!(shell.state.model().tracks.len(), 2);
        }

        // 收藏/播放队列选中的曲目与两份 generation 一起保持稳定。
        shell.app.snapshot = snapshot(vec![track("a")]);
        shell.app.snapshot_generation += 1;
        for _ in 0..4 {
            frame(&mut shell);
            let tracks = &shell.state.model().tracks;
            assert_eq!(tracks.len(), 1);
            assert!(tracks.iter().all(|item| item.id != "b"));
        }
        assert_eq!(
            shell.app.model_generation, shell.app.snapshot_generation,
            "稳态不应再触发静态重建"
        );
        assert_eq!(
            shell.app.model_generation, shell.state_model_generation,
            "缓冲与 UiState 的 generation 必须一起交换"
        );
        assert_eq!(shell.state.model().tracks[0].id, "a");
    }
}
