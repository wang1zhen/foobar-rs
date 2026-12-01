//! GPUI 预览入口（`--gpui`，opt-in）：本地媒体库 + 播放栏。
//!
//! 默认仍是 eframe/egui 壳。这里只做宿主装配：模型从 [`App`](crate::App) 推到
//! `fb_ui::gpui_view`，用户动作和偏好提交再落回同一套后端逻辑。托盘、系统媒体
//! 控制、NowPlaying/MPRIS、远程/插件界面本批明确不注册。

use std::{error::Error, rc::Rc, time::Duration};

use fb_ui::gpui_view::{GpuiView, PreferencesChanged, ViewAction};
use gpui::{
    App as GpuiApp, Application, Bounds, Context, Entity, Platform, Render, Subscription, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, prelude::*, px, size,
};

use crate::{App, Dirs};

/// 轮询间隔与 legacy 的 200ms 重绘节奏一致。
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const WINDOW_SIZE: [f32; 2] = [1280.0, 800.0];
const APP_ID: &str = "io.github.wang1zhen.foobar-rs";

/// 跑 GPUI 预览主循环。返回后由 `main` 决定退出码。
pub(crate) fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    Application::with_platform(platform()).run(move |cx: &mut GpuiApp| {
        let bounds = Bounds::centered(None, size(px(WINDOW_SIZE[0]), px(WINDOW_SIZE[1])), cx);
        if let Err(err) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(
                    px(fb_ui::tokens::size::MIN_WINDOW[0]),
                    px(fb_ui::tokens::size::MIN_WINDOW[1]),
                )),
                titlebar: Some(TitlebarOptions {
                    title: Some("foobar-rs".into()),
                    ..Default::default()
                }),
                app_id: Some(APP_ID.to_owned()),
                ..Default::default()
            },
            move |window, cx| {
                // gpui 只在 Window::new 成功后才调用根视图工厂；目录/库/扫描等
                // 持久化初始化必须留到这里，避免开窗失败却已写库或启动扫描。
                let app = match start_host() {
                    Ok(app) => app,
                    Err(err) => {
                        eprintln!("GPUI 预览启动失败：{err}");
                        std::process::exit(1);
                    }
                };
                cx.new(|cx| PreviewHost::new(app, window, cx))
            },
        ) {
            // 走到这里时还没有任何窗口/未保存状态；直接以非零退出码暴露失败。
            // 不能用 `cx.quit()`：Linux 在 launch 回调里调用它不会阻止随后的
            // event loop 启动，进程会一直挂着。
            eprintln!("GPUI 预览打开窗口失败：{err}");
            std::process::exit(1);
        }
    });
    Ok(())
}

/// 开窗成功后才可调用的宿主初始化：目录、媒体库、worker 与首次扫描/插件加载。
fn start_host() -> Result<App, Box<dyn Error + Send + Sync>> {
    let dirs = Dirs::resolve()?;
    let mut app = App::new(&dirs)?;
    app.startup();
    Ok(app)
}

/// 窗口根视图：持后端、视图实体、订阅和轮询任务。
///
/// 轮询任务只持 `WeakEntity`，并由本实体持有 `Task`；窗口关闭 → 根视图释放 →
/// 任务 drop，定时器随之停止。
struct PreviewHost {
    app: App,
    view: Entity<GpuiView>,
    _subscriptions: [Subscription; 2],
    _poll: Task<()>,
    #[cfg(test)]
    ticks: Rc<std::cell::Cell<u32>>,
    #[cfg(test)]
    renders: Rc<std::cell::Cell<u32>>,
    #[cfg(test)]
    actions: u32,
}

impl PreviewHost {
    fn new(app: App, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut app = app;
        // 初始模型直接交给视图；之后宿主缓冲区只保留动态字段。
        let model = std::mem::take(&mut app.model);
        let view = cx.new(|cx| GpuiView::new(model, app.settings.ui.clone(), cx));
        let action_sub = cx.subscribe(&view, |host, _view, event: &ViewAction, cx| {
            // 正在 emit 的视图实体不重入；动作处理完再统一推模型。
            #[cfg(test)]
            {
                host.actions += 1;
            }
            host.app.handle_action(event.0.clone());
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |host, cx| host.push_model(cx)).ok();
            });
        });
        let prefs_sub = cx.subscribe(&view, |host, _view, event: &PreferencesChanged, cx| {
            // 只有真实提交才落盘；同值提交也重试。失败标记由 App 统一记录，
            // 下一次 push_model 会喂给同一块设置保存告警。
            host.app.commit_ui_preferences(event.0.clone());
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |host, cx| host.push_model(cx)).ok();
            });
        });
        let poll = cx.spawn_in(window, async move |host, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if host
                    .update_in(cx, |host, window, cx| host.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            app,
            view,
            _subscriptions: [action_sub, prefs_sub],
            _poll: poll,
            #[cfg(test)]
            ticks: Rc::new(std::cell::Cell::new(0)),
            #[cfg(test)]
            renders: Rc::new(std::cell::Cell::new(0)),
            #[cfg(test)]
            actions: 0,
        }
    }

    /// drain 共享 worker，保持 legacy 的顺序（托盘/媒体控制本批不注册）。
    fn tick(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.ticks.set(self.ticks.get() + 1);
        self.app.poll_plugins();
        self.app.poll_audio();
        self.app.poll_scan();
        self.app.poll_convert();
        self.app.poll_remote();
        self.app.update_position();
        self.push_model(cx);
    }

    /// 把宿主模型推给视图：静态部分只在 generation 变化时移动，动态字段逐一
    /// 比较后才覆盖。返回 true 时视图才重绘；稳态 tick 不产生渲染。
    fn push_model(&mut self, cx: &mut GpuiApp) {
        let rebuilt = self.app.sync_model();
        let save_failed = self.app.settings_save_failed;
        let view = self.view.clone();
        let app = &mut self.app;
        view.update(cx, |view, cx| {
            view.update_model(
                |model| {
                    let mut changed = rebuilt;
                    if rebuilt {
                        model.albums = std::mem::take(&mut app.model.albums);
                        model.tracks = std::mem::take(&mut app.model.tracks);
                        model.playlists = std::mem::take(&mut app.model.playlists);
                        model.auto_playlists = std::mem::take(&mut app.model.auto_playlists);
                        model.covers = std::mem::take(&mut app.model.covers);
                    }
                    update_if_changed(&mut model.playback, &app.model.playback, &mut changed);
                    update_if_changed(&mut model.remote, &app.model.remote, &mut changed);
                    update_if_changed(
                        &mut model.plugin_source_results,
                        &app.model.plugin_source_results,
                        &mut changed,
                    );
                    update_if_changed(&mut model.sources, &app.model.sources, &mut changed);
                    update_if_changed(
                        &mut model.radio_stations,
                        &app.model.radio_stations,
                        &mut changed,
                    );
                    update_if_changed(&mut model.plugins, &app.model.plugins, &mut changed);
                    update_if_changed(
                        &mut model.library_folders,
                        &app.model.library_folders,
                        &mut changed,
                    );
                    update_if_changed(
                        &mut model.library_path,
                        &app.model.library_path,
                        &mut changed,
                    );
                    update_if_changed(&mut model.scanning, &app.model.scanning, &mut changed);
                    update_if_changed(&mut model.status, &app.model.status, &mut changed);
                    changed
                },
                cx,
            );
            // 目录保存与 UI 偏好共用同一告警；只在真实保存后由 App 标记翻转。
            view.set_preferences_save_failed(save_failed, cx);
        });
    }
}

/// 只在值实际变化时覆盖，复用已有堆分配；返回是否发生变化。
fn update_if_changed<T: PartialEq + Clone>(dst: &mut T, src: &T, changed: &mut bool) {
    if dst != src {
        dst.clone_from(src);
        *changed = true;
    }
}

impl Render for PreviewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.renders.set(self.renders.get() + 1);
        self.view.clone()
    }
}

fn platform() -> Rc<dyn Platform> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        gpui_linux::current_platform(false)
    }
    #[cfg(target_os = "macos")]
    {
        Rc::new(gpui_macos::MacPlatform::new(false))
    }
    #[cfg(target_os = "windows")]
    {
        Rc::new(gpui_windows::WindowsPlatform::new(false).expect("初始化 Windows 平台失败"))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::rc::Rc;

    use fb_core::TrackId;
    use fb_library::TrackRecord;
    use fb_ui::{LibraryFolder, UiAction};
    use gpui::{TestAppContext, VisualTestContext, px, size};

    use super::*;
    use crate::settings::Settings;

    fn app_with_temp_dirs() -> (tempfile::TempDir, App) {
        let temp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: temp.path().join("config"),
            data: temp.path().join("data"),
        };
        fs::create_dir_all(&dirs.config).unwrap();
        fs::create_dir_all(&dirs.data).unwrap();
        (temp, App::new(&dirs).unwrap())
    }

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

    fn tracks_in_view(handle: &gpui::WindowHandle<PreviewHost>, cx: &mut TestAppContext) -> usize {
        let view = cx.read(|app| handle.read(app).unwrap().view.clone());
        cx.update(|app| {
            view.update(app, |view, cx| {
                let mut count = 0;
                view.update_model(
                    |model| {
                        count = model.tracks.len();
                        false
                    },
                    cx,
                );
                count
            })
        })
    }

    #[gpui::test]
    fn action_is_applied_once_and_static_model_is_not_rebuilt_while_steady(
        cx: &mut TestAppContext,
    ) {
        let (_temp, app) = app_with_temp_dirs();
        let handle = cx.open_window(size(px(1280.0), px(800.0)), move |window, cx| {
            PreviewHost::new(app, window, cx)
        });

        let view = cx.read(|app| handle.read(app).unwrap().view.clone());
        cx.update(|app| view.update(app, |_, cx| cx.emit(ViewAction(UiAction::Next))));
        cx.run_until_parked();
        assert_eq!(cx.read(|app| handle.read(app).unwrap().actions), 1);

        // 换一份 snapshot 后推一次，静态曲目应移动到视图里。
        cx.update(|app| {
            handle
                .update(app, |host, _, cx| {
                    host.app.snapshot.tracks = vec![track("a")];
                    host.app.snapshot_generation += 1;
                    host.push_model(cx);
                })
                .unwrap();
        });
        assert_eq!(tracks_in_view(&handle, cx), 1);
        assert!(
            cx.read(|app| handle.read(app).unwrap().app.model.tracks.is_empty()),
            "静态曲目推给视图后不应在宿主缓冲里重复保留"
        );

        // 稳态再推若干次，没有 snapshot 变化就不能清空视图里的曲目。
        for _ in 0..3 {
            cx.update(|app| {
                handle
                    .update(app, |host, _, cx| host.push_model(cx))
                    .unwrap();
            });
            assert_eq!(tracks_in_view(&handle, cx), 1);
        }
    }

    #[gpui::test]
    fn poll_stops_after_window_is_removed(cx: &mut TestAppContext) {
        let (_temp, app) = app_with_temp_dirs();
        let handle = cx.open_window(size(px(640.0), px(480.0)), move |window, cx| {
            PreviewHost::new(app, window, cx)
        });
        let ticks = cx.read(|app| handle.read(app).unwrap().ticks.clone());

        cx.executor().advance_clock(POLL_INTERVAL * 3);
        cx.run_until_parked();
        let started = ticks.get();
        assert!(started > 0, "窗口打开后轮询应启动");

        cx.update(|app| {
            handle
                .update(app, |_, window, _| window.remove_window())
                .unwrap();
        });
        cx.run_until_parked();
        let after_removal = ticks.get();

        cx.executor().advance_clock(POLL_INTERVAL * 4);
        cx.run_until_parked();
        assert_eq!(
            ticks.get(),
            after_removal,
            "窗口关闭后定时器必须停止（不能靠进程退出）"
        );
        let _: Rc<Cell<u32>> = ticks;
    }

    #[gpui::test]
    fn idle_ticks_do_not_render_until_model_changes(cx: &mut TestAppContext) {
        let (_temp, app) = app_with_temp_dirs();
        let handle = cx.open_window(size(px(1280.0), px(800.0)), move |window, cx| {
            PreviewHost::new(app, window, cx)
        });
        // 首次推一次，把构造期状态/降级提示全部落到视图，作为稳态基线。
        cx.update(|app| {
            handle
                .update(app, |host, _, cx| host.push_model(cx))
                .unwrap();
        });
        cx.run_until_parked();
        let renders = cx.read(|app| handle.read(app).unwrap().renders.clone());
        let before = renders.get();
        assert!(before > 0, "打开窗口后至少应渲染过一帧");

        for _ in 0..4 {
            cx.executor().advance_clock(POLL_INTERVAL);
            cx.run_until_parked();
        }
        assert_eq!(
            renders.get(),
            before,
            "model 没有可观察变化时，5Hz tick 不应通知/重绘"
        );

        // 内容变化后必须恢复渲染。
        cx.update(|app| {
            handle
                .update(app, |host, _, cx| {
                    host.app.snapshot.tracks = vec![track("a")];
                    host.app.snapshot_generation += 1;
                    host.push_model(cx);
                })
                .unwrap();
        });
        cx.run_until_parked();
        assert!(
            renders.get() > before,
            "曲目变化后应重绘（before={before}, now={}）",
            renders.get()
        );
    }

    #[gpui::test]
    fn preferences_save_failure_banner_clears_on_retry(cx: &mut TestAppContext) {
        let (_temp, app) = app_with_temp_dirs();
        let path = app.settings_path.clone();
        // 先写一份有效设置，失败后旧文件仍可读。
        app.settings.save(&path).unwrap();
        let handle = cx.open_window(size(px(1280.0), px(800.0)), move |window, cx| {
            PreviewHost::new(app, window, cx)
        });
        cx.run_until_parked();
        let view = cx.read(|app| handle.read(app).unwrap().view.clone());
        let mut prefs = cx.read(|app| handle.read(app).unwrap().app.settings.ui.clone());
        prefs.eq_enabled = !prefs.eq_enabled;

        let mut vx = VisualTestContext::from_window(handle.into(), cx);
        let tmp = path.with_extension("json.tmp");
        fs::create_dir(&tmp).unwrap();
        vx.update(|_, app| {
            view.update(app, |_, cx| cx.emit(PreferencesChanged(prefs.clone())));
        });
        vx.run_until_parked();
        assert!(
            vx.debug_bounds("prefs-error").is_some(),
            "落盘失败后应显示独立的设置保存提示"
        );

        vx.run_until_parked();
        let retry = vx
            .debug_bounds("prefs-retry")
            .expect("失败提示上应有重试按钮");

        fs::remove_dir(&tmp).unwrap();
        // 点界面上的“重试”按钮，走原 PreferencesChanged 事件（同值重试）。
        vx.simulate_click(retry.center(), gpui::Modifiers::none());
        vx.run_until_parked();
        assert!(
            vx.debug_bounds("prefs-error").is_none(),
            "重试成功后提示必须清除"
        );
    }

    fn host_state<R>(vx: &VisualTestContext, f: impl FnOnce(&PreviewHost) -> R) -> R {
        let handle = vx.windows()[0]
            .downcast::<PreviewHost>()
            .expect("窗口根视图应为 PreviewHost");
        vx.cx.read(|app| f(handle.read(app).unwrap()))
    }

    #[gpui::test]
    fn folder_save_failure_uses_banner_and_retry_persists_settings(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: temp.path().join("config"),
            data: temp.path().join("data"),
        };
        fs::create_dir_all(&dirs.config).unwrap();
        fs::create_dir_all(&dirs.data).unwrap();
        let music = temp.path().join("music");
        fs::create_dir(&music).unwrap();
        let settings_path = dirs.config.join("settings.json");
        let original = Settings {
            folders: vec![LibraryFolder {
                path: music.display().to_string(),
                recursive: true,
                excludes: Vec::new(),
            }],
            volume: 0.5,
            ..Settings::default()
        };
        original.save(&settings_path).unwrap();

        let mut app = App::new(&dirs).unwrap();
        app.sync_model();
        let handle = cx.open_window(size(px(1280.0), px(800.0)), move |window, cx| {
            PreviewHost::new(app, window, cx)
        });
        cx.run_until_parked();
        let host_entity = cx.update(|app| handle.root(app).unwrap());
        let mut vx = VisualTestContext::from_window(handle.into(), cx);
        vx.run_until_parked();

        let settings_button = vx.debug_bounds("settings").expect("应有设置按钮");
        vx.simulate_click(settings_button.center(), gpui::Modifiers::none());
        vx.run_until_parked();
        assert!(
            vx.debug_bounds("settings-modal").is_some(),
            "设置 modal 应打开"
        );

        // 先占住 .tmp，后续目录保存一定失败。
        let tmp = settings_path.with_extension("json.tmp");
        fs::create_dir(&tmp).unwrap();

        let new_path = format!("{}-new", music.display());
        let field = vx
            .debug_bounds("settings-path-0")
            .expect("应有目录路径输入框");
        vx.simulate_click(field.center(), gpui::Modifiers::none());
        vx.simulate_keystrokes("ctrl-a");
        vx.simulate_input(&new_path);
        vx.simulate_keystrokes("enter");
        vx.run_until_parked();

        let loaded = Settings::load(&settings_path).0;
        assert_eq!(
            loaded.folders[0].path, original.folders[0].path,
            "保存失败后旧文件必须原样保留"
        );
        let (failed, memory_path) = host_state(&vx, |host| {
            (
                host.app.settings_save_failed,
                host.app.settings.folders[0].path.clone(),
            )
        });
        assert!(failed, "目录保存失败必须记录到共享标记");
        assert_eq!(memory_path, new_path, "内存中的目录改动保留待重试");
        assert!(
            vx.debug_bounds("prefs-error").is_some(),
            "独立告警应在设置 modal 上可见"
        );
        assert!(
            vx.debug_bounds("settings-modal").is_some(),
            "保存失败不能关掉设置 modal"
        );

        // 普通状态更新（扫描/toast）不能清掉独立告警。
        vx.update(|_, app| {
            host_entity.update(app, |host, cx| {
                host.app.status = Some("普通状态".into());
                host.push_model(cx);
            });
        });
        vx.run_until_parked();
        assert!(
            vx.debug_bounds("prefs-error").is_some(),
            "普通 status 更新不得清除设置保存告警"
        );
        assert!(host_state(&vx, |host| host.app.settings_save_failed));

        // 解除阻塞，点同一个重试按钮：保存整份当前 Settings，不改 UI 偏好。
        fs::remove_dir(&tmp).unwrap();
        let retry = vx
            .debug_bounds("prefs-retry")
            .expect("失败提示上应有重试按钮");
        vx.simulate_click(retry.center(), gpui::Modifiers::none());
        vx.run_until_parked();

        let loaded = Settings::load(&settings_path).0;
        assert_eq!(
            loaded.folders[0].path, new_path,
            "重试必须落盘失败过的目录改动"
        );
        assert_eq!(loaded.ui, original.ui, "重试按钮不应更改 UI 偏好");
        assert!(
            vx.debug_bounds("prefs-error").is_none(),
            "重试成功后独立告警必须清除"
        );
        assert!(!host_state(&vx, |host| host.app.settings_save_failed));
    }
}
