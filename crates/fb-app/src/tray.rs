//! 系统托盘：Linux 用 StatusNotifierItem（ksni），Windows/macOS 用 tray-icon。
//!
//! 托盘只通过 channel 发命令，不直接操作界面或播放。

use fb_core::{PlaybackSnapshot, PlaybackStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePlay,
    Next,
    Previous,
    Stop,
    Show,
    Quit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

pub fn tray_state_from_playback(snapshot: &PlaybackSnapshot) -> TrayState {
    let (title, artist) = match &snapshot.track {
        Some(track) if !track.title.trim().is_empty() => (
            track.title.clone(),
            track.artist.clone().unwrap_or_default(),
        ),
        _ => ("foobar-rs".to_owned(), String::new()),
    };
    TrayState {
        title,
        artist,
        playing: snapshot.status == PlaybackStatus::Playing,
    }
}

pub fn playback_menu_label(playing: bool) -> &'static str {
    if playing { "暂停" } else { "播放" }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{TrayCommand, TrayState, playback_menu_label};
    use ksni::{
        MenuItem, Tray,
        blocking::{Handle, TrayMethods},
        menu::StandardItem,
    };
    use std::sync::mpsc::Sender;

    pub type TrayHandle = Handle<FoobarTray>;

    pub struct FoobarTray {
        sender: Sender<TrayCommand>,
        state: TrayState,
        icon: ksni::Icon,
    }

    impl Tray for FoobarTray {
        fn id(&self) -> String {
            "io.github.wang1zhen.foobar-rs".into()
        }

        fn title(&self) -> String {
            if self.state.title.is_empty() {
                "foobar-rs".into()
            } else {
                self.state.title.clone()
            }
        }

        fn icon_name(&self) -> String {
            // 与安装脚本、安装包放进图标主题的文件名一致。
            "io.github.wang1zhen.foobar-rs".into()
        }

        /// 没有安装到图标主题时（如直接运行构建产物）的后备图。
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![self.icon.clone()]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.sender.send(TrayCommand::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let play = self.sender.clone();
            let next = self.sender.clone();
            let previous = self.sender.clone();
            let stop = self.sender.clone();
            let show = self.sender.clone();
            let quit = self.sender.clone();
            vec![
                StandardItem {
                    label: playback_menu_label(self.state.playing).into(),
                    activate: Box::new(move |_| {
                        let _ = play.send(TrayCommand::TogglePlay);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "下一首".into(),
                    activate: Box::new(move |_| {
                        let _ = next.send(TrayCommand::Next);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "上一首".into(),
                    activate: Box::new(move |_| {
                        let _ = previous.send(TrayCommand::Previous);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "停止".into(),
                    activate: Box::new(move |_| {
                        let _ = stop.send(TrayCommand::Stop);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "显示窗口".into(),
                    activate: Box::new(move |_| {
                        let _ = show.send(TrayCommand::Show);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "退出".into(),
                    activate: Box::new(move |_| {
                        let _ = quit.send(TrayCommand::Quit);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub fn spawn(
        sender: Sender<TrayCommand>,
        icon: image::RgbaImage,
    ) -> Result<TrayHandle, String> {
        FoobarTray {
            sender,
            state: TrayState::default(),
            icon: argb_icon(&icon),
        }
        .spawn()
        .map_err(|err| err.to_string())
    }

    pub fn update(handle: &TrayHandle, state: TrayState) {
        let _ = handle.update(|tray| tray.state = state);
    }

    /// StatusNotifierItem 要求网络字节序的 ARGB32。
    fn argb_icon(icon: &image::RgbaImage) -> ksni::Icon {
        ksni::Icon {
            width: icon.width() as i32,
            height: icon.height() as i32,
            data: icon
                .pixels()
                .flat_map(|pixel| {
                    let [r, g, b, a] = pixel.0;
                    [a, r, g, b]
                })
                .collect(),
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn icon_pixels_are_argb() {
            let icon = image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 4]));
            let icon = super::argb_icon(&icon);
            assert_eq!((icon.width, icon.height), (2, 1));
            assert_eq!(icon.data, [4, 1, 2, 3, 4, 1, 2, 3]);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::{TrayCommand, TrayState, playback_menu_label};
    use std::sync::{Arc, mpsc::Sender};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };

    /// 句柄不能跨线程，留在创建它的主线程上；drop 时图标消失。
    pub struct TrayHandle {
        icon: TrayIcon,
        play: MenuItem,
    }

    pub fn spawn(
        sender: Sender<TrayCommand>,
        icon: image::RgbaImage,
    ) -> Result<TrayHandle, String> {
        let (width, height) = icon.dimensions();
        let icon =
            Icon::from_rgba(icon.into_raw(), width, height).map_err(|err| err.to_string())?;

        let play = MenuItem::new(playback_menu_label(false), true, None);
        let menu = Menu::new();
        menu.append(&play).map_err(|err| err.to_string())?;
        let mut commands = vec![(play.id().clone(), TrayCommand::TogglePlay)];
        for (label, command) in [
            ("下一首", TrayCommand::Next),
            ("上一首", TrayCommand::Previous),
            ("停止", TrayCommand::Stop),
            ("显示窗口", TrayCommand::Show),
            ("退出", TrayCommand::Quit),
        ] {
            if command == TrayCommand::Show {
                menu.append(&PredefinedMenuItem::separator())
                    .map_err(|err| err.to_string())?;
            }
            let item = MenuItem::new(label, true, None);
            menu.append(&item).map_err(|err| err.to_string())?;
            commands.push((item.id().clone(), command));
        }

        let menu_sender = sender.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some((_, command)) = commands.iter().find(|(id, _)| *id == event.id) {
                let _ = menu_sender.send(*command);
            }
        })));
        // macOS 左键按惯例打开菜单；Windows 左键显示窗口，右键打开菜单。
        let click_shows_window = cfg!(target_os = "windows");
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && click_shows_window
            {
                let _ = sender.send(TrayCommand::Show);
            }
        }));

        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("foobar-rs")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(!click_shows_window)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(TrayHandle { icon, play })
    }

    pub fn update(handle: &TrayHandle, state: TrayState) {
        handle.play.set_text(playback_menu_label(state.playing));
        let tooltip = if state.artist.is_empty() {
            state.title
        } else {
            format!("{} - {}", state.title, state.artist)
        };
        let _ = handle.icon.set_tooltip(Some(tooltip));
    }
}

pub use platform::{TrayHandle, spawn, update};

#[cfg(test)]
mod tests {
    use super::*;
    use fb_core::{MediaLocation, PlaybackSnapshot, PlaybackStatus, Track, TrackId};
    use std::time::Duration;

    fn snapshot(track: Option<Track>, status: PlaybackStatus) -> PlaybackSnapshot {
        PlaybackSnapshot {
            track,
            status,
            position: Duration::ZERO,
            duration: None,
            volume: 0.7,
        }
    }

    fn track(title: &str, artist: Option<&str>) -> Track {
        Track {
            id: TrackId::new("local:1"),
            location: MediaLocation::Local {
                segment: None,
                path: "/music/a.flac".into(),
            },
            title: title.into(),
            artist: artist.map(str::to_owned),
            album: None,
            duration: None,
        }
    }

    #[test]
    fn tray_state_follows_playback() {
        let idle = tray_state_from_playback(&snapshot(None, PlaybackStatus::Stopped));
        assert_eq!(idle.title, "foobar-rs");
        assert_eq!(idle.artist, "");
        assert!(!idle.playing);

        let playing = tray_state_from_playback(&snapshot(
            Some(track("Song", Some("Artist"))),
            PlaybackStatus::Playing,
        ));
        assert_eq!(playing.title, "Song");
        assert_eq!(playing.artist, "Artist");
        assert!(playing.playing);

        let paused =
            tray_state_from_playback(&snapshot(Some(track("Song", None)), PlaybackStatus::Paused));
        assert_eq!(paused.artist, "");
        assert!(!paused.playing);
    }

    #[test]
    fn playback_menu_label_tracks_state() {
        assert_eq!(playback_menu_label(true), "暂停");
        assert_eq!(playback_menu_label(false), "播放");
    }
}
