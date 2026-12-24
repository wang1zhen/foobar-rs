//! 曲目列表的排序、文件夹浏览和多选。

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, Modifiers, Role, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, div, px,
};

use crate::columns::ColumnField;
use crate::model::{TrackItem, UiAction, UiModel};
use crate::prefs::ColumnSort;

use super::glyphs::{Glyph, icon};
use super::playlists::action_button;
use super::theme::{
    CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_M, SPACE_M, SPACE_S, SPACE_XS, TRACK_ROW, color,
};
use super::{GpuiView, ViewKind};

/// 当前文件夹里的一个子文件夹。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FolderEntry {
    pub(super) path: String,
    pub(super) name: String,
    /// 含所有下级目录。
    pub(super) tracks: usize,
}

pub(super) struct BrowseState {
    /// 正在看的文件夹；`None` 是音乐目录列表。
    pub(super) folder: Option<String>,
    pub(super) selected: HashSet<String>,
    /// Shift 连选的起点。
    anchor: Option<String>,
    pub(super) folder_scroll: UniformListScrollHandle,
    header_focus: [FocusHandle; ColumnField::SORTABLE.len()],
    focus_up: FocusHandle,
    focus_play: FocusHandle,
}

impl BrowseState {
    pub(super) fn new(cx: &mut Context<GpuiView>) -> Self {
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            folder: None,
            selected: HashSet::new(),
            anchor: None,
            folder_scroll: UniformListScrollHandle::new(),
            header_focus: std::array::from_fn(|_| handle()),
            focus_up: handle(),
            focus_play: handle(),
        }
    }

    pub(super) fn retain(&mut self, model: &UiModel) {
        if self.selected.is_empty() {
            return;
        }
        let alive: HashSet<&str> = model.tracks.iter().map(|track| track.id.as_str()).collect();
        self.selected.retain(|id| alive.contains(id.as_str()));
    }

    pub(super) fn button_focused(&self, window: &Window) -> bool {
        self.header_focus
            .iter()
            .chain([&self.focus_up, &self.focus_play])
            .any(|handle| handle.is_focused(window))
    }
}

/// 文件夹行的焦点键；与曲目共用一张表，前缀避免和曲目 id 相撞。
pub(super) const FOLDER_FOCUS: &str = "folder:";

/// 按列排序曲目下标。相等时保持原来的顺序（专辑内仍按碟号、音轨号）。
pub(super) fn sort_tracks(indices: &mut [usize], tracks: &[TrackItem], sort: &ColumnSort) {
    let Some(field) = ColumnField::parse(&sort.field) else {
        return;
    };
    let text = |pick: fn(&TrackItem) -> &str, indices: &mut [usize]| {
        let mut keyed: Vec<(String, usize)> = indices
            .iter()
            .map(|&index| (pick(&tracks[index]).to_lowercase(), index))
            .collect();
        keyed.sort_by(|a, b| directed(a.0.cmp(&b.0), sort.descending));
        for (slot, (_, index)) in indices.iter_mut().zip(keyed) {
            *slot = index;
        }
    };
    let number = |pick: fn(&TrackItem) -> u32, indices: &mut [usize]| {
        indices
            .sort_by(|&a, &b| directed(pick(&tracks[a]).cmp(&pick(&tracks[b])), sort.descending));
    };
    match field {
        ColumnField::No => number(|track| track.no, indices),
        ColumnField::Title => text(|track| &track.title, indices),
        ColumnField::Artist => text(|track| &track.artist, indices),
        ColumnField::Album => text(|track| &track.album, indices),
        ColumnField::Format => text(|track| &track.format, indices),
        ColumnField::Rating => number(|track| u32::from(track.rating), indices),
        ColumnField::Duration => number(|track| track.duration_secs, indices),
        ColumnField::Custom => {}
    }
}

fn directed(order: Ordering, descending: bool) -> Ordering {
    if descending { order.reverse() } else { order }
}

/// `folder` 下的子文件夹，以及直接放在里面的曲目。
///
/// `matching` 是通过筛选的曲目下标。`folder` 为 `None` 时列出音乐目录。
pub(super) fn folder_contents(
    model: &UiModel,
    folder: Option<&str>,
    matching: &[usize],
) -> (Vec<FolderEntry>, Vec<usize>) {
    let Some(folder) = folder else {
        let roots = model.library_roots.iter().map(|path| {
            let count = matching
                .iter()
                .filter(|&&index| is_inside(&model.tracks[index], path))
                .count();
            FolderEntry {
                path: path.clone(),
                name: path.clone(),
                tracks: count,
            }
        });
        return (roots.filter(|root| root.tracks > 0).collect(), Vec::new());
    };
    let base = Path::new(folder);
    let mut children: BTreeMap<String, usize> = BTreeMap::new();
    let mut direct = Vec::new();
    for &index in matching {
        let Ok(rest) = Path::new(&model.tracks[index].folder).strip_prefix(base) else {
            continue;
        };
        match rest.components().next() {
            Some(name) => {
                *children
                    .entry(name.as_os_str().to_string_lossy().into_owned())
                    .or_default() += 1;
            }
            None => direct.push(index),
        }
    }
    let mut folders: Vec<FolderEntry> = children
        .into_iter()
        .map(|(name, tracks)| FolderEntry {
            path: base.join(&name).to_string_lossy().into_owned(),
            name,
            tracks,
        })
        .collect();
    folders.sort_by_cached_key(|entry| entry.name.to_lowercase());
    (folders, direct)
}

pub(super) fn is_inside(track: &TrackItem, folder: &str) -> bool {
    Path::new(&track.folder).starts_with(folder)
}

impl GpuiView {
    /// 点列头：升序 → 降序 → 恢复默认顺序。
    pub(super) fn toggle_sort(&mut self, field: ColumnField, cx: &mut Context<Self>) {
        let current = self.prefs.columns.sort.take();
        self.prefs.columns.sort = match current {
            Some(sort) if sort.field == field.as_str() => {
                (!sort.descending).then_some(ColumnSort {
                    descending: true,
                    ..sort
                })
            }
            _ => Some(ColumnSort {
                field: field.as_str().to_owned(),
                descending: false,
            }),
        };
        self.search_caches.dirty = true;
        self.commit_prefs(cx);
    }

    /// 列头；`sortable` 有值且不是自定义列时可以点击排序。
    pub(super) fn header_cell(
        &self,
        column: &crate::columns::PlacedColumn,
        p: &Palette,
        sortable: Option<&mut Context<Self>>,
    ) -> AnyElement {
        let field = column.field;
        let cell = div().w(px(column.width)).flex_shrink_0().truncate();
        let slot = ColumnField::SORTABLE.iter().position(|item| *item == field);
        let (Some(slot), Some(cx)) = (slot, sortable) else {
            return cell.child(field.label()).into_any_element();
        };
        let sort = self
            .prefs
            .columns
            .sort
            .as_ref()
            .filter(|sort| sort.field == field.as_str());
        let (mark, state) = match sort {
            Some(sort) if sort.descending => (" ↓", "，降序"),
            Some(_) => (" ↑", "，升序"),
            None => ("", ""),
        };
        let name = if field == ColumnField::No {
            "音轨号"
        } else {
            field.label()
        };
        let primary = p.primary;
        cell.id(("track-sort", slot))
            .debug_selector(move || format!("track-sort-{}", field.as_str()))
            .track_focus(&self.browse.header_focus[slot])
            .role(Role::Button)
            .aria_label(SharedString::from(format!("按{name}排序{state}")))
            .cursor_pointer()
            .when(column.right_aligned, |el| {
                el.text_align(gpui::TextAlign::Right)
            })
            .when(sort.is_some(), |el| el.text_color(color(primary)))
            .hover(|style| style.text_color(color(primary)))
            .focus_visible(|style| style.border_1().border_color(color(primary)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_sort(field, cx)))
            .child(format!("{}{mark}", field.label()))
            .into_any_element()
    }

    // -------------------------------------------------------- 播放与多选

    /// 普通点击播放；Ctrl 点击增减选择；Shift 点击连选。
    pub(super) fn click_track(&mut self, id: &str, modifiers: Modifiers, cx: &mut Context<Self>) {
        if !self.model.tracks.iter().any(|track| track.id == id) {
            return;
        }
        if modifiers.shift {
            self.select_range(id);
        } else if modifiers.secondary(cx) {
            self.toggle_selected(id);
        } else {
            self.browse.selected.clear();
            self.browse.anchor = Some(id.to_owned());
            self.play_from_view(id, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_selected(&mut self, id: &str) {
        if !self.browse.selected.remove(id) {
            self.browse.selected.insert(id.to_owned());
        }
        self.browse.anchor = Some(id.to_owned());
    }

    fn select_range(&mut self, id: &str) {
        let position = |wanted: &str| {
            self.search_caches
                .tracks
                .iter()
                .position(|&index| self.model.tracks[index].id == wanted)
        };
        let Some(end) = position(id) else {
            return;
        };
        let start = self
            .browse
            .anchor
            .as_deref()
            .and_then(position)
            .unwrap_or(end);
        self.browse.selected = self.search_caches.tracks[start.min(end)..=start.max(end)]
            .iter()
            .map(|&index| self.model.tracks[index].id.clone())
            .collect();
    }

    /// Ctrl+A / Esc；处理了就返回 true。
    pub(super) fn selection_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.view, ViewKind::Tracks | ViewKind::Folders) {
            return false;
        }
        let keystroke = &event.keystroke;
        if keystroke.key == "a" && keystroke.modifiers == Modifiers::secondary_key(cx) {
            self.browse.selected = self
                .search_caches
                .tracks
                .iter()
                .map(|&index| self.model.tracks[index].id.clone())
                .collect();
        } else if keystroke.key == "escape" && !self.browse.selected.is_empty() {
            self.browse.selected.clear();
        } else {
            return false;
        }
        window.prevent_default();
        cx.notify();
        true
    }

    /// 右键菜单作用的曲目：点在选择之内就是整个选择（按列表顺序），否则只有这一首。
    pub(super) fn menu_targets(&self, id: &str) -> Vec<String> {
        if !self.browse.selected.contains(id) {
            return vec![id.to_owned()];
        }
        let visible: Vec<String> = self
            .search_caches
            .tracks
            .iter()
            .map(|&index| &self.model.tracks[index].id)
            .filter(|id| self.browse.selected.contains(*id))
            .cloned()
            .collect();
        if visible.iter().any(|item| item == id) {
            visible
        } else {
            vec![id.to_owned()]
        }
    }

    /// 排过序或在文件夹里时，队列跟着看到的列表走；否则是整个媒体库。
    fn play_from_view(&mut self, id: &str, cx: &mut Context<Self>) {
        let own_order = self.view == ViewKind::Folders || self.prefs.columns.sort.is_some();
        let tracks: Vec<String> = if own_order {
            self.search_caches
                .tracks
                .iter()
                .map(|&index| self.model.tracks[index].id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let action = match tracks.iter().position(|track| track == id) {
            Some(start) => UiAction::PlayTracks { tracks, start },
            None => UiAction::PlayTrack(id.to_owned()),
        };
        self.emit_action(cx, action);
    }

    // ------------------------------------------------------------ 文件夹

    pub(super) fn open_folder(
        &mut self,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browse.folder = folder;
        self.browse.selected.clear();
        self.browse.anchor = None;
        self.browse
            .folder_scroll
            .scroll_to_item(0, ScrollStrategy::Top);
        self.search_caches.dirty = true;
        // 原来聚焦的行已经不在了。
        window.focus(&self.focus.root, cx);
        cx.notify();
    }

    pub(super) fn parent_folder(&self) -> Option<String> {
        let folder = self.browse.folder.as_deref()?;
        if self
            .model
            .library_roots
            .iter()
            .any(|root| Path::new(root) == Path::new(folder))
        {
            return None;
        }
        Path::new(folder)
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
    }

    /// 当前文件夹连同下级目录里、通过筛选的全部曲目。
    fn play_folder(&mut self, cx: &mut Context<Self>) {
        let tracks: Vec<String> = self
            .search_caches
            .in_folder
            .iter()
            .map(|&index| self.model.tracks[index].id.clone())
            .collect();
        if !tracks.is_empty() {
            self.emit_action(cx, UiAction::PlayTracks { tracks, start: 0 });
        }
    }

    pub(super) fn render_folder_bar(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let folder = self.browse.folder.clone();
        let label = folder.clone().unwrap_or_else(|| "音乐目录".to_owned());
        let has_tracks = !self.search_caches.in_folder.is_empty();
        div()
            .debug_selector(|| "folder-bar".into())
            .flex()
            .items_center()
            .gap(px(SPACE_S))
            .mt(px(SPACE_S))
            .child(action_button(
                "folder-up",
                "上一级",
                folder.is_some(),
                &self.browse.focus_up,
                p,
                cx,
                |this, window, cx| {
                    let parent = this.parent_folder();
                    this.open_folder(parent, window, cx);
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(label),
            )
            .child(action_button(
                "folder-play",
                "播放此文件夹",
                has_tracks,
                &self.browse.focus_play,
                p,
                cx,
                |this, _, cx| this.play_folder(cx),
            ))
            .into_any_element()
    }

    pub(super) fn folder_row(
        &mut self,
        position: usize,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = self.search_caches.folders[position].clone();
        let focus = self
            .playlists
            .track_focus_for(&format!("{FOLDER_FOCUS}{}", entry.path), cx);
        let path = entry.path;
        div()
            .id(SharedString::from(format!("folder-row-{path}")))
            .debug_selector(move || format!("folder-{position}"))
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(SharedString::from(format!(
                "文件夹 {}，{} 首",
                entry.name, entry.tracks
            )))
            .h(px(TRACK_ROW))
            .w_full()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .px(px(SPACE_S))
            .rounded(px(RADIUS_M))
            .cursor_pointer()
            .hover(|style| style.bg(color(p.surface_container_high)))
            .focus_visible(|style| style.border_1().border_color(color(p.primary)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_folder(Some(path.clone()), window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.move_track_focus(position, event, window, cx);
            }))
            .child(icon(Glyph::Folder, 16.0, color(p.on_surface_variant)))
            .child(div().flex_1().min_w_0().truncate().child(entry.name))
            .child(
                div()
                    .mr(px(SPACE_XS))
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(format!("{} 首", entry.tracks)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, folder: &str, artist: &str, rating: u8) -> TrackItem {
        TrackItem {
            id: id.to_owned(),
            folder: folder.to_owned(),
            artist: artist.to_owned(),
            rating,
            ..TrackItem::default()
        }
    }

    fn sorted(tracks: &[TrackItem], field: &str, descending: bool) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..tracks.len()).collect();
        let sort = ColumnSort {
            field: field.to_owned(),
            descending,
        };
        sort_tracks(&mut indices, tracks, &sort);
        indices
    }

    #[test]
    fn sorting_ignores_case_and_keeps_ties_in_order() {
        let tracks = [
            track("a", "", "beta", 3),
            track("b", "", "Alpha", 3),
            track("c", "", "alpha", 5),
        ];
        assert_eq!(sorted(&tracks, "artist", false), [1, 2, 0]);
        assert_eq!(sorted(&tracks, "artist", true), [0, 1, 2]);
        assert_eq!(sorted(&tracks, "rating", true), [2, 0, 1]);
        assert_eq!(sorted(&tracks, "nonsense", false), [0, 1, 2]);
    }

    #[test]
    fn folders_list_children_and_direct_tracks() {
        let model = UiModel {
            library_roots: vec!["/music".to_owned()],
            tracks: vec![
                track("a", "/music/Rock/One", "", 0),
                track("b", "/music/Rock/Two", "", 0),
                track("c", "/music/ambient", "", 0),
                track("d", "/music", "", 0),
                // 名字只是前缀相同，不在目录里。
                track("e", "/music2", "", 0),
            ],
            ..UiModel::default()
        };
        let all = [0, 1, 2, 3, 4];
        let (roots, direct) = folder_contents(&model, None, &all);
        assert_eq!((roots.len(), roots[0].tracks), (1, 4));
        assert!(direct.is_empty());

        let (folders, direct) = folder_contents(&model, Some("/music"), &all);
        let names: Vec<_> = folders
            .iter()
            .map(|entry| (entry.name.as_str(), entry.tracks))
            .collect();
        assert_eq!(names, [("ambient", 1), ("Rock", 2)]);
        assert_eq!(direct, [3]);
        assert_eq!(
            folders[1].path,
            Path::new("/music").join("Rock").to_string_lossy()
        );
    }
}
