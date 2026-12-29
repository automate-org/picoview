use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, ExternalPaths, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Pixels, Point, PromptButton,
    PromptLevel, Render, RenderImage, ScrollHandle, SharedString, Styled, Subscription, Task,
    Window, div, point, prelude::FluentBuilder as _, px, svg,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use gpui::{CursorStyle, MouseButton, ResizeEdge, transparent_black};
use picoview_core::{
    ExifData, ExifParser, MediaItem, OpenTarget, RecentItem, RecentsStore, Scanner,
};

use crate::image_loader::{
    DEFAULT_DISPLAY_MAX_DIM, LoadedPhoto, decode_photo, decode_thumbnail,
    render_image_to_gpui_image,
};
use crate::views::{self, theme};

#[derive(Clone)]
pub enum PhotoLoadState {
    Idle,
    Loading,
    Ready(LoadedPhoto),
    Error(String),
}

#[derive(Clone)]
pub enum ThumbnailState {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

pub struct PicoViewApp {
    pub photo_list: Vec<MediaItem>,
    pub active_index: usize,
    pub recents: Vec<RecentItem>,
    pub is_external_open: bool,

    pub zoom: f32,
    pub rotation_deg: i32,
    pub pan: Point<Pixels>,
    pub is_dragging_pan: bool,
    pub drag_start_mouse: Point<Pixels>,
    pub drag_start_pan: Point<Pixels>,

    pub show_exif: bool,
    pub show_filmstrip: bool,
    pub needs_filmstrip_scroll: bool,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    center_on_restore: bool,
    pub exif_data: Option<ExifData>,
    pub toast: Option<String>,

    pub current_photo: PhotoLoadState,
    pub photo_epoch: u64,
    pub last_ambient_bg: Option<Arc<RenderImage>>,
    pub thumbnails: HashMap<String, ThumbnailState>,
    thumbnail_order: VecDeque<String>,
    thumbnail_decode_queue: VecDeque<String>,
    thumbnail_pending: HashSet<String>,
    thumbnail_decode_in_flight: usize,

    photo_cache: HashMap<String, LoadedPhoto>,
    photo_cache_order: VecDeque<String>,
    prefetch_in_flight: HashSet<String>,

    pub focus_handle: FocusHandle,
    pub filmstrip_scroll_handle: ScrollHandle,

    photo_task: Option<Task<()>>,
    prefetch_task: Option<Task<()>>,
    full_res_task: Option<Task<()>>,
    exif_task: Option<Task<()>>,
    toast_task: Option<Task<()>>,
    recents_save_task: Option<Task<()>>,
    open_generation: u64,
    is_deleting: bool,
    window_bounds_subscription: Option<Subscription>,
}

#[cfg(target_os = "windows")]
const MAX_PHOTO_CACHE: usize = 2;
#[cfg(not(target_os = "windows"))]
const MAX_PHOTO_CACHE: usize = 3;

const MAX_THUMBNAILS: usize = 64;
const MAX_CONCURRENT_THUMBNAIL_DECODES: usize = 2;

impl Focusable for PicoViewApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PicoViewApp {
    pub fn new(initial_target: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let recents = RecentsStore::load();
        let mut app = Self {
            photo_list: Vec::new(),
            active_index: 0,
            recents,
            is_external_open: false,
            zoom: 1.0,
            rotation_deg: 0,
            pan: point(px(0.0), px(0.0)),
            is_dragging_pan: false,
            drag_start_mouse: point(px(0.0), px(0.0)),
            drag_start_pan: point(px(0.0), px(0.0)),
            show_exif: false,
            show_filmstrip: false,
            needs_filmstrip_scroll: false,
            is_fullscreen: false,
            is_maximized: true,
            center_on_restore: false,
            exif_data: None,
            toast: None,
            current_photo: PhotoLoadState::Idle,
            photo_epoch: 0,
            last_ambient_bg: None,
            thumbnails: HashMap::new(),
            thumbnail_order: VecDeque::new(),
            thumbnail_decode_queue: VecDeque::new(),
            thumbnail_pending: HashSet::new(),
            thumbnail_decode_in_flight: 0,
            photo_cache: HashMap::new(),
            photo_cache_order: VecDeque::new(),
            prefetch_in_flight: HashSet::new(),
            focus_handle: cx.focus_handle(),
            filmstrip_scroll_handle: ScrollHandle::new(),
            photo_task: None,
            prefetch_task: None,
            full_res_task: None,
            exif_task: None,
            toast_task: None,
            recents_save_task: None,
            open_generation: 0,
            is_deleting: false,
            window_bounds_subscription: None,
        };

        // Preload thumbnails for recent history cards
        for recent in app.recents.iter().take(6).cloned().collect::<Vec<_>>() {
            app.ensure_thumbnail(&recent.path, cx);
        }

        if let Some(target) = initial_target {
            app.open_target(target, true, cx);
        }

        app
    }

    pub fn current_item(&self) -> Option<&MediaItem> {
        self.photo_list.get(self.active_index)
    }

    pub fn quarter_turns(&self) -> usize {
        self.rotation_deg.rem_euclid(360) as usize / 90
    }

    pub fn open_target(&mut self, target_path: PathBuf, external: bool, cx: &mut Context<Self>) {
        self.open_generation = self.open_generation.wrapping_add(1);
        let open_gen = self.open_generation;

        match Scanner::open_target_path(&target_path) {
            Ok(OpenTarget::SinglePhoto {
                siblings,
                current_index,
            }) => {
                self.finish_open_list(siblings, current_index, external, open_gen, cx);
            }
            Ok(OpenTarget::Folder { items, .. }) => {
                if items.is_empty() {
                    self.show_toast("文件夹内没有受支持的图片", cx);
                    return;
                }
                self.finish_open_list(items, 0, external, open_gen, cx);
            }
            Err(err) => {
                self.show_toast(format!("无法打开图片: {err}"), cx);
            }
        }
    }

    fn finish_open_list(
        &mut self,
        items: Vec<MediaItem>,
        index: usize,
        external: bool,
        open_gen: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(target_item) = items.get(index).cloned() else {
            return;
        };

        // When transitioning from the Welcome screen, decode the first photo before switching views
        // so the Viewer never renders a blank / unblurred transition frame.
        if !external
            && self.photo_list.is_empty()
            && !self.photo_cache.contains_key(&target_item.path)
        {
            let path = target_item.path.clone();
            let path_buf = PathBuf::from(&path);
            let task = cx.spawn(async move |this, cx| {
                let decoded = cx
                    .background_executor()
                    .spawn(async move { decode_photo(&path_buf, Some(DEFAULT_DISPLAY_MAX_DIM)) })
                    .await;

                this.update(cx, |app, cx| {
                    if app.open_generation != open_gen {
                        return;
                    }
                    match decoded {
                        Ok(mut photo) => {
                            let mut items = items;
                            if let Some(item) = items.get_mut(index) {
                                item.width = photo.original_width;
                                item.height = photo.original_height;
                            }
                            let _ = photo.render_image_for_rotation(0);
                            app.is_external_open = false;
                            app.photo_list = items;
                            app.active_index = index;
                            app.photo_epoch = app.photo_epoch.wrapping_add(1);
                            app.reset_viewport(true);
                            app.exif_data = None;
                            app.last_ambient_bg = Some(photo.ambient_bg.clone());
                            app.insert_photo_cache(path, photo.clone(), cx);
                            app.current_photo = PhotoLoadState::Ready(photo);

                            RecentsStore::add_entry(
                                &mut app.recents,
                                target_item.path,
                                target_item.filename,
                            );
                            app.schedule_recents_save(cx);
                            app.schedule_prefetch_neighbors(cx);
                            cx.notify();
                        }
                        Err(err) => {
                            app.show_toast(format!("无法打开图片: {err}"), cx);
                        }
                    }
                })
                .ok();
            });
            self.photo_task = Some(task);
            return;
        }

        self.is_external_open = external;
        self.photo_list = items;
        self.set_active_photo(index, cx);
    }

    pub fn set_active_photo(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.set_active_photo_with_delay(idx, Duration::ZERO, cx);
    }

    pub fn set_active_photo_with_delay(
        &mut self,
        idx: usize,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.photo_list.len() {
            return;
        }
        self.active_index = idx;
        self.photo_epoch = self.photo_epoch.wrapping_add(1);
        self.reset_viewport(true);
        self.exif_data = None;
        self.full_res_task = None;

        let item = self.photo_list[idx].clone();
        RecentsStore::add_entry(&mut self.recents, item.path.clone(), item.filename.clone());
        self.schedule_recents_save(cx);

        if self.show_filmstrip {
            self.needs_filmstrip_scroll = true;
            self.preload_nearby_thumbnails(cx);
        }

        self.load_current_photo_with_delay(item.path.clone(), delay, cx);
        if self.show_exif {
            self.load_exif(item.path, cx);
        }
        cx.notify();
    }

    #[cfg(not(target_os = "macos"))]
    fn schedule_drop_images(&self, images: Vec<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if images.is_empty() {
            return;
        }
        cx.spawn(async move |_this, cx| {
            let _ = cx.update(|cx| {
                for img in images {
                    cx.drop_image(img, None);
                }
            });
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    fn schedule_drop_images(&self, _images: Vec<Arc<RenderImage>>, _cx: &mut Context<Self>) {}

    fn evict_photo_cache_entry(&mut self, evicted_path: &str, cx: &mut Context<Self>) {
        if let Some(evicted) = self.photo_cache.remove(evicted_path) {
            self.drop_photo_images_if_unused(evicted, cx);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn drop_photo_images_if_unused(&self, photo: LoadedPhoto, cx: &mut Context<Self>) {
        let keep_ambient = self.last_ambient_bg.as_ref().map(|bg| bg.id);
        let mut referenced: HashSet<_> = match &self.current_photo {
            PhotoLoadState::Ready(cur) => {
                cur.all_render_images().into_iter().map(|i| i.id).collect()
            }
            _ => HashSet::new(),
        };
        for cached in self.photo_cache.values() {
            referenced.extend(cached.all_render_images().into_iter().map(|i| i.id));
        }
        let to_drop: Vec<Arc<RenderImage>> = photo
            .all_render_images()
            .into_iter()
            .filter(|img| Some(img.id) != keep_ambient && !referenced.contains(&img.id))
            .collect();
        self.schedule_drop_images(to_drop, cx);
    }

    #[cfg(target_os = "macos")]
    fn drop_photo_images_if_unused(&self, _photo: LoadedPhoto, _cx: &mut Context<Self>) {}

    fn drop_replaced_current_photo(&self, prev: PhotoLoadState, cx: &mut Context<Self>) {
        if let PhotoLoadState::Ready(photo) = prev {
            self.drop_photo_images_if_unused(photo, cx);
        }
    }

    fn insert_photo_cache(&mut self, path: String, photo: LoadedPhoto, cx: &mut Context<Self>) {
        if self.photo_cache.contains_key(&path) {
            if let Some(prev) = self.photo_cache.insert(path.clone(), photo) {
                self.photo_cache_order.retain(|p| p != &path);
                self.photo_cache_order.push_back(path);
                self.drop_photo_images_if_unused(prev, cx);
            }
            return;
        }

        while self.photo_cache_order.len() >= MAX_PHOTO_CACHE {
            if let Some(evicted_path) = self.photo_cache_order.pop_front() {
                self.evict_photo_cache_entry(&evicted_path, cx);
            }
        }

        self.photo_cache.insert(path.clone(), photo);
        self.photo_cache_order.push_back(path);
    }

    fn schedule_prefetch_neighbors(&mut self, cx: &mut Context<Self>) {
        let mut neighbors = Vec::new();
        if self.active_index + 1 < self.photo_list.len() {
            neighbors.push(self.photo_list[self.active_index + 1].path.clone());
        }
        #[cfg(not(target_os = "windows"))]
        if let Some(prev_idx) = self.active_index.checked_sub(1)
            && let Some(item) = self.photo_list.get(prev_idx)
        {
            neighbors.push(item.path.clone());
        }
        let to_prefetch: Vec<String> = neighbors
            .into_iter()
            .filter(|p| !self.photo_cache.contains_key(p) && !self.prefetch_in_flight.contains(p))
            .collect();

        if to_prefetch.is_empty() {
            self.prefetch_task = None;
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;

            // Decode neighbors sequentially (one at a time) to avoid parallel full-image RAM spikes
            for path in to_prefetch {
                let should_skip = this
                    .update(cx, |app, _| {
                        if app.photo_cache.contains_key(&path)
                            || app.prefetch_in_flight.contains(&path)
                        {
                            true
                        } else {
                            app.prefetch_in_flight.insert(path.clone());
                            false
                        }
                    })
                    .unwrap_or(true);
                if should_skip {
                    continue;
                }

                let path_buf = PathBuf::from(&path);
                let decoded = cx
                    .background_executor()
                    .spawn(async move { decode_photo(&path_buf, Some(DEFAULT_DISPLAY_MAX_DIM)) })
                    .await;

                let _ = this.update(cx, |app, cx| {
                    app.prefetch_in_flight.remove(&path);
                    if let Ok(photo) = decoded {
                        app.insert_photo_cache(path, photo, cx);
                    }
                });
            }
        });
        self.prefetch_task = Some(task);
    }

    fn load_current_photo_with_delay(
        &mut self,
        path: String,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        self.prefetch_task = None;
        self.prefetch_in_flight.clear();

        if let Some(cached) = self.photo_cache.get(&path).cloned() {
            // Refresh LRU order so recently viewed neighbors are evicted last.
            self.photo_cache_order.retain(|p| p != &path);
            self.photo_cache_order.push_back(path.clone());
            if let Some(item) = self.photo_list.get_mut(self.active_index) {
                item.width = cached.original_width;
                item.height = cached.original_height;
            }
            self.last_ambient_bg = Some(cached.ambient_bg.clone());
            let prev = std::mem::replace(&mut self.current_photo, PhotoLoadState::Ready(cached));
            self.drop_replaced_current_photo(prev, cx);
            self.photo_task = None;
            self.schedule_prefetch_neighbors(cx);
            return;
        }

        let prev = std::mem::replace(&mut self.current_photo, PhotoLoadState::Loading);
        self.drop_replaced_current_photo(prev, cx);
        let path_buf = PathBuf::from(&path);
        let task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let decoded = cx
                .background_executor()
                .spawn(async move { decode_photo(&path_buf, Some(DEFAULT_DISPLAY_MAX_DIM)) })
                .await;

            this.update(cx, |app, cx| {
                if app.current_item().map(|i| i.path.as_str()) != Some(path.as_str()) {
                    return;
                }
                match decoded {
                    Ok(photo) => {
                        if let Some(item) = app.photo_list.get_mut(app.active_index) {
                            item.width = photo.original_width;
                            item.height = photo.original_height;
                        }
                        app.last_ambient_bg = Some(photo.ambient_bg.clone());
                        app.insert_photo_cache(path, photo.clone(), cx);
                        let prev =
                            std::mem::replace(&mut app.current_photo, PhotoLoadState::Ready(photo));
                        app.drop_replaced_current_photo(prev, cx);
                        app.schedule_prefetch_neighbors(cx);
                    }
                    Err(err) => {
                        app.current_photo = PhotoLoadState::Error(err.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.photo_task = Some(task);
    }

    fn maybe_upgrade_full_res(&mut self, cx: &mut Context<Self>) {
        if self.zoom <= 1.25 || self.full_res_task.is_some() {
            return;
        }
        let needs_upgrade = matches!(
            &self.current_photo,
            PhotoLoadState::Ready(photo) if photo.is_downsampled
        );
        if !needs_upgrade {
            return;
        }
        let Some(path) = self.current_item().map(|i| i.path.clone()) else {
            return;
        };
        let path_buf = PathBuf::from(&path);
        let task = cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { decode_photo(&path_buf, None) })
                .await;

            this.update(cx, |app, cx| {
                app.full_res_task = None;
                if app.current_item().map(|i| i.path.as_str()) != Some(path.as_str()) {
                    return;
                }
                if let Ok(full_photo) = decoded {
                    app.last_ambient_bg = Some(full_photo.ambient_bg.clone());
                    app.insert_photo_cache(path, full_photo.clone(), cx);
                    let prev = std::mem::replace(
                        &mut app.current_photo,
                        PhotoLoadState::Ready(full_photo),
                    );
                    app.drop_replaced_current_photo(prev, cx);
                    cx.notify();
                }
            })
            .ok();
        });
        self.full_res_task = Some(task);
    }

    fn load_exif(&mut self, path: String, cx: &mut Context<Self>) {
        let path_buf = PathBuf::from(&path);
        let task = cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_executor()
                .spawn(async move { ExifParser::parse(&path_buf).ok() })
                .await;

            this.update(cx, |app, cx| {
                if app.current_item().map(|i| i.path.as_str()) == Some(path.as_str()) {
                    app.exif_data = parsed;
                    cx.notify();
                }
            })
            .ok();
        });
        self.exif_task = Some(task);
    }

    pub fn ensure_thumbnail(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.thumbnails.contains_key(path) {
            return;
        }
        self.thumbnails
            .insert(path.to_string(), ThumbnailState::Loading);
        self.thumbnail_order.push_back(path.to_string());

        while self.thumbnail_order.len() > MAX_THUMBNAILS {
            if let Some(old_path) = self.thumbnail_order.pop_front() {
                if self.recents.iter().take(6).any(|r| r.path == old_path) {
                    continue;
                }
                // Drop any state (Ready, Failed or Loading) so an evicted path can be
                // requested again; keeping a stale Loading entry would stall it forever.
                if let Some(ThumbnailState::Ready(img)) = self.thumbnails.remove(&old_path) {
                    self.schedule_drop_images(vec![img], cx);
                }
            }
        }

        if self.thumbnail_pending.insert(path.to_string()) {
            self.thumbnail_decode_queue.push_back(path.to_string());
        }
        self.pump_thumbnail_queue(cx);
    }

    fn pump_thumbnail_queue(&mut self, cx: &mut Context<Self>) {
        while self.thumbnail_decode_in_flight < MAX_CONCURRENT_THUMBNAIL_DECODES {
            let Some(path) = self.thumbnail_decode_queue.pop_front() else {
                break;
            };
            if !matches!(self.thumbnails.get(&path), Some(ThumbnailState::Loading)) {
                self.thumbnail_pending.remove(&path);
                continue;
            }
            self.thumbnail_decode_in_flight += 1;
            let path_buf = PathBuf::from(&path);
            cx.spawn(async move |this, cx| {
                let thumb = cx
                    .background_executor()
                    .spawn(async move { decode_thumbnail(&path_buf, 128) })
                    .await;

                let _ = this.update(cx, |app, cx| {
                    app.thumbnail_decode_in_flight =
                        app.thumbnail_decode_in_flight.saturating_sub(1);
                    app.thumbnail_pending.remove(&path);
                    if matches!(app.thumbnails.get(&path), Some(ThumbnailState::Loading)) {
                        match thumb {
                            Ok(image) => {
                                app.thumbnails.insert(path, ThumbnailState::Ready(image));
                            }
                            Err(_) => {
                                app.thumbnails.insert(path, ThumbnailState::Failed);
                            }
                        }
                    } else if let Ok(image) = thumb {
                        app.schedule_drop_images(vec![image], cx);
                    }
                    app.pump_thumbnail_queue(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn preload_nearby_thumbnails(&mut self, cx: &mut Context<Self>) {
        let start = self.active_index.saturating_sub(15);
        let end = (self.active_index + 16).min(self.photo_list.len());
        let paths: Vec<String> = self.photo_list[start..end]
            .iter()
            .filter(|it| !self.thumbnails.contains_key(&it.path))
            .map(|it| it.path.clone())
            .collect();
        for p in paths {
            self.ensure_thumbnail(&p, cx);
        }
    }

    pub fn next_photo(&mut self, cx: &mut Context<Self>) {
        if self.active_index + 1 < self.photo_list.len() {
            self.set_active_photo(self.active_index + 1, cx);
        }
    }

    pub fn prev_photo(&mut self, cx: &mut Context<Self>) {
        if self.active_index > 0 {
            self.set_active_photo(self.active_index - 1, cx);
        }
    }

    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(0.2, 15.0);
        if self.zoom <= 1.0 {
            self.pan = point(px(0.0), px(0.0));
        } else {
            self.maybe_upgrade_full_res(cx);
        }
    }

    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom * factor, cx);
    }

    pub fn toggle_double_click_zoom(&mut self, cx: &mut Context<Self>) {
        if (self.zoom - 1.0).abs() < 0.01 {
            self.set_zoom(2.5, cx);
        } else {
            self.reset_viewport(false);
        }
    }

    pub fn reset_viewport(&mut self, reset_rotation: bool) {
        self.zoom = 1.0;
        self.pan = point(px(0.0), px(0.0));
        self.is_dragging_pan = false;
        if reset_rotation {
            self.rotation_deg = 0;
        }
    }

    pub fn rotate_left(&mut self) {
        self.rotation_deg -= 90;
    }

    pub fn rotate_right(&mut self) {
        self.rotation_deg += 90;
    }

    pub fn toggle_filmstrip(&mut self, cx: &mut Context<Self>) {
        self.show_filmstrip = !self.show_filmstrip;
        if self.show_filmstrip {
            self.needs_filmstrip_scroll = true;
            self.preload_nearby_thumbnails(cx);
        }
        cx.notify();
    }

    pub fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.window_bounds_subscription.is_some() {
            return;
        }
        let subscription = cx.observe_window_bounds(window, |this, window, cx| {
            let is_fullscreen = window.is_fullscreen();
            // While waiting for an unmaximize to settle (and be recentered), ignore
            // stale maximize reports from the window manager.
            let is_maximized = if this.center_on_restore {
                this.is_maximized
            } else {
                window.is_maximized()
            };
            if this.is_fullscreen != is_fullscreen || this.is_maximized != is_maximized {
                if is_maximized {
                    this.center_on_restore = false;
                }
                this.is_fullscreen = is_fullscreen;
                this.is_maximized = is_maximized;
                cx.notify();
            }
        });
        self.window_bounds_subscription = Some(subscription);
    }

    fn center_window_on_display(window: &mut Window, cx: &App) {
        let Some(display) = window.display(cx) else {
            return;
        };
        let display_bounds = display.bounds();
        let size = window.bounds().size;
        let centered = Bounds::centered_at(display_bounds.center(), size);
        window.set_window_bounds(centered);
    }

    pub fn toggle_maximize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_fullscreen {
            return;
        }
        let next = !self.is_maximized;
        window.zoom_window();
        self.is_maximized = next;
        if next {
            self.center_on_restore = false;
        } else {
            self.center_on_restore = true;
            cx.spawn_in(window, async move |this, cx| {
                for _ in 0..20 {
                    cx.background_executor()
                        .timer(Duration::from_millis(40))
                        .await;
                    let done = this
                        .update_in(cx, |this, window, cx| {
                            if !this.center_on_restore {
                                return true;
                            }
                            if window.is_maximized() {
                                return false;
                            }
                            this.center_on_restore = false;
                            this.is_maximized = false;
                            Self::center_window_on_display(window, cx);
                            cx.notify();
                            true
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.center_on_restore {
                        this.center_on_restore = false;
                        this.is_maximized = window.is_maximized();
                        if !this.is_maximized {
                            Self::center_window_on_display(window, cx);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.is_fullscreen;
        window.toggle_fullscreen();
        self.is_fullscreen = next;
        if next {
            self.show_toast("已进入全屏，按 F 或 Esc 退出", cx);
        }
        cx.notify();
    }

    pub fn toggle_exif(&mut self, cx: &mut Context<Self>) {
        self.show_exif = !self.show_exif;
        if self.show_exif
            && let Some(item) = self.current_item()
        {
            let path = item.path.clone();
            self.load_exif(path, cx);
        }
        cx.notify();
    }

    fn schedule_recents_save(&mut self, cx: &mut Context<Self>) {
        let recents = self.recents.clone();
        let task = cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            RecentsStore::save(&recents);
        });
        self.recents_save_task = Some(task);
    }

    pub fn flush_recents(&mut self) {
        self.recents_save_task = None;
        RecentsStore::save(&self.recents);
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(msg.into());
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            this.update(cx, |app, cx| {
                app.toast = None;
                cx.notify();
            })
            .ok();
        });
        self.toast_task = Some(task);
        cx.notify();
    }

    pub fn copy_current_image(&mut self, cx: &mut Context<Self>) {
        let turns = self.quarter_turns();
        let item_path = self.current_item().map(|i| i.path.clone());
        let (render_img, is_downsampled) = match &mut self.current_photo {
            PhotoLoadState::Ready(photo) => {
                let downsampled = photo.is_downsampled;
                (photo.render_image_for_rotation(turns), downsampled)
            }
            _ => {
                if let Some(path) = item_path {
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                    self.show_toast("已复制文件路径到剪贴板", cx);
                }
                return;
            }
        };

        let fallback_path = item_path.clone();
        cx.spawn(async move |this, cx| {
            let encoded = cx
                .background_executor()
                .spawn(async move {
                    if is_downsampled
                        && let Some(ref p) = item_path
                        && let Ok(mut full) = decode_photo(PathBuf::from(p).as_path(), None)
                    {
                        let full_img = full.render_image_for_rotation(turns);
                        return render_image_to_gpui_image(&full_img);
                    }
                    render_image_to_gpui_image(&render_img)
                })
                .await;

            this.update(cx, |app, cx| match encoded {
                Ok(gpui_img) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&gpui_img));
                    app.show_toast("已复制图片到剪贴板", cx);
                }
                Err(err) => {
                    if let Some(path) = fallback_path {
                        cx.write_to_clipboard(ClipboardItem::new_string(path));
                    }
                    app.show_toast(format!("复制失败: {err}"), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn delete_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_deleting {
            return;
        }
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        self.is_deleting = true;

        let msg = format!("确定将照片 \"{}\" 移入系统回收站吗？", item.filename);
        let answer_rx = window.prompt(
            PromptLevel::Warning,
            &msg,
            Some("此操作会将文件移动到系统回收站，可在回收站中恢复。"),
            &[PromptButton::ok("移入回收站"), PromptButton::cancel("取消")],
            cx,
        );

        cx.spawn_in(window, async move |this, cx| {
            let choice = answer_rx.await.unwrap_or(1);
            if choice != 0 {
                let _ = this.update(cx, |app, _| {
                    app.is_deleting = false;
                });
                return;
            }

            let path_to_trash = item.path.clone();
            let delete_res = cx
                .background_executor()
                .spawn(async move { trash::delete(&path_to_trash) })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                app.is_deleting = false;
                match delete_res {
                    Ok(()) => {
                        if app.active_index < app.photo_list.len()
                            && app.photo_list[app.active_index].path == item.path
                        {
                            app.photo_list.remove(app.active_index);
                        }
                        app.recents.retain(|r| r.path != item.path);
                        app.thumbnail_order.retain(|p| p != &item.path);
                        app.thumbnail_pending.remove(&item.path);
                        if let Some(ThumbnailState::Ready(img)) = app.thumbnails.remove(&item.path)
                        {
                            app.schedule_drop_images(vec![img], cx);
                        }
                        if app.photo_list.is_empty() {
                            app.close_viewer(window, cx);
                            return;
                        }
                        let next_idx = app.active_index.min(app.photo_list.len() - 1);
                        app.set_active_photo(next_idx, cx);
                    }
                    Err(err) => {
                        app.show_toast(format!("删除失败: {err}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择图片".into()),
        });

        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(first) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_target(first, false, cx);
                });
            }
        })
        .detach();
    }

    pub fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_fullscreen {
            window.toggle_fullscreen();
            self.is_fullscreen = false;
        }
        self.flush_recents();
        if self.is_external_open {
            cx.quit();
        } else {
            self.open_generation = self.open_generation.wrapping_add(1);
            self.photo_task = None;
            self.prefetch_task = None;
            self.full_res_task = None;
            self.exif_task = None;
            self.photo_list.clear();
            self.active_index = 0;

            #[cfg(not(target_os = "macos"))]
            {
                let mut to_drop = Vec::new();
                if let PhotoLoadState::Ready(photo) =
                    std::mem::replace(&mut self.current_photo, PhotoLoadState::Idle)
                {
                    to_drop.extend(photo.all_render_images());
                }
                if let Some(bg) = self.last_ambient_bg.take() {
                    to_drop.push(bg);
                }
                for (_, photo) in self.photo_cache.drain() {
                    to_drop.extend(photo.all_render_images());
                }
                self.schedule_drop_images(to_drop, cx);
            }
            #[cfg(target_os = "macos")]
            {
                self.current_photo = PhotoLoadState::Idle;
                self.last_ambient_bg = None;
                self.photo_cache.clear();
            }
            self.photo_cache_order.clear();
            self.prefetch_in_flight.clear();
            self.thumbnail_decode_queue.clear();
            self.thumbnail_pending.clear();

            let recent_paths: HashSet<String> = self
                .recents
                .iter()
                .take(6)
                .map(|r| r.path.clone())
                .collect();
            let old_thumbs: Vec<(String, ThumbnailState)> = self.thumbnails.drain().collect();
            self.thumbnail_order.clear();
            let mut thumb_drops = Vec::new();
            for (path, state) in old_thumbs {
                if recent_paths.contains(&path) {
                    self.thumbnail_order.push_back(path.clone());
                    self.thumbnails.insert(path, state);
                } else if let ThumbnailState::Ready(img) = state {
                    thumb_drops.push(img);
                }
            }
            self.schedule_drop_images(thumb_drops, cx);

            self.exif_data = None;
            self.show_exif = false;
            self.show_filmstrip = false;
            self.needs_filmstrip_scroll = false;
            self.reset_viewport(true);
            for recent in self.recents.iter().take(6).cloned().collect::<Vec<_>>() {
                self.ensure_thumbnail(&recent.path, cx);
            }
            cx.notify();
        }
    }

    pub fn clear_recents(&mut self, cx: &mut Context<Self>) {
        self.recents.clear();
        self.flush_recents();
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if mods.secondary() && key.eq_ignore_ascii_case("o") {
            self.pick_file(window, cx);
            cx.stop_propagation();
            return;
        }

        if mods.secondary() && key.eq_ignore_ascii_case("q") {
            self.flush_recents();
            cx.quit();
            return;
        }

        if !mods.secondary() && key.eq_ignore_ascii_case("q") {
            self.flush_recents();
            cx.quit();
            return;
        }

        if self.photo_list.is_empty() {
            if key == "escape" {
                self.flush_recents();
                cx.quit();
            }
            return;
        }

        if mods.secondary() && key.eq_ignore_ascii_case("c") {
            self.copy_current_image(cx);
            cx.stop_propagation();
            return;
        }

        if self.is_fullscreen && key == "escape" {
            self.toggle_fullscreen(window, cx);
            cx.stop_propagation();
            return;
        }

        match key {
            "right" | "pagedown" | "space" => {
                if event.is_held {
                    if self.active_index + 1 < self.photo_list.len() {
                        self.set_active_photo_with_delay(
                            self.active_index + 1,
                            Duration::from_millis(60),
                            cx,
                        );
                    }
                } else {
                    self.next_photo(cx);
                }
                cx.stop_propagation();
            }
            "left" | "pageup" => {
                if event.is_held {
                    if self.active_index > 0 {
                        self.set_active_photo_with_delay(
                            self.active_index - 1,
                            Duration::from_millis(60),
                            cx,
                        );
                    }
                } else {
                    self.prev_photo(cx);
                }
                cx.stop_propagation();
            }
            "up" | "+" | "=" => {
                self.zoom_by(1.2, cx);
                cx.notify();
                cx.stop_propagation();
            }
            "down" | "-" => {
                self.zoom_by(1.0 / 1.2, cx);
                cx.notify();
                cx.stop_propagation();
            }
            "0" => {
                self.reset_viewport(false);
                cx.notify();
                cx.stop_propagation();
            }
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                let multiple = key.parse::<f32>().unwrap_or(1.0);
                self.set_zoom(multiple, cx);
                cx.notify();
                cx.stop_propagation();
            }
            "f" | "f11" => {
                self.toggle_fullscreen(window, cx);
                cx.stop_propagation();
            }
            "r" => {
                if mods.shift {
                    self.rotate_left();
                } else {
                    self.rotate_right();
                }
                cx.notify();
                cx.stop_propagation();
            }
            "t" => {
                self.toggle_filmstrip(cx);
                cx.stop_propagation();
            }
            "i" => {
                self.toggle_exif(cx);
                cx.stop_propagation();
            }
            "delete" | "backspace" => {
                self.delete_current(window, cx);
                cx.stop_propagation();
            }
            "escape" | "l" => {
                self.close_viewer(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for PicoViewApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_drag_over = cx.has_active_drag();
        let is_viewing = !self.photo_list.is_empty();

        div()
            .id("picoview-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(if is_viewing {
                if self.is_fullscreen {
                    theme::FULLSCREEN_BG
                } else {
                    theme::VIEWER_BG_MASK
                }
            } else {
                theme::BG_MASK
            })
            .text_color(theme::TEXT_PRIMARY)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                if let Some(first) = paths.paths().first() {
                    this.open_target(first.clone(), false, cx);
                }
            }))
            .child(if is_viewing {
                views::viewer::render_viewer(self, window, cx).into_any_element()
            } else {
                views::welcome::render_welcome(self, cx).into_any_element()
            })
            .when(is_drag_over, |el| el.child(render_drag_overlay()))
            .when_some(self.toast.clone(), |el, msg| el.child(render_toast(msg)))
            .when(!self.is_fullscreen, |el| el.child(render_resize_handles()))
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn render_resize_handles() -> impl IntoElement {
    const EDGE: Pixels = px(6.0);
    const CORNER: Pixels = px(10.0);

    fn handle(
        id: &'static str,
        edge: ResizeEdge,
        cursor: CursorStyle,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .absolute()
            .cursor(cursor)
            .bg(transparent_black())
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
    }

    div()
        .absolute()
        .inset_0()
        .child(
            handle("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                .top_0()
                .left_0()
                .right_0()
                .h(EDGE),
        )
        .child(
            handle(
                "resize-bottom",
                ResizeEdge::Bottom,
                CursorStyle::ResizeUpDown,
            )
            .bottom_0()
            .left_0()
            .right_0()
            .h(EDGE),
        )
        .child(
            handle(
                "resize-left",
                ResizeEdge::Left,
                CursorStyle::ResizeLeftRight,
            )
            .left_0()
            .top_0()
            .bottom_0()
            .w(EDGE),
        )
        .child(
            handle(
                "resize-right",
                ResizeEdge::Right,
                CursorStyle::ResizeLeftRight,
            )
            .right_0()
            .top_0()
            .bottom_0()
            .w(EDGE),
        )
        .child(
            handle(
                "resize-top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .top_0()
            .left_0()
            .w(CORNER)
            .h(CORNER),
        )
        .child(
            handle(
                "resize-top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .top_0()
            .right_0()
            .w(CORNER)
            .h(CORNER),
        )
        .child(
            handle(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .bottom_0()
            .left_0()
            .w(CORNER)
            .h(CORNER),
        )
        .child(
            handle(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .bottom_0()
            .right_0()
            .w(CORNER)
            .h(CORNER),
        )
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn render_resize_handles() -> impl IntoElement {
    div()
}

fn render_drag_overlay() -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .bg(theme::DRAG_OVERLAY_BG)
        .border_4()
        .border_dashed()
        .border_color(theme::ACCENT_BLUE)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .p_8()
                .bg(theme::CARD_BG_STRONG)
                .rounded_2xl()
                .border_1()
                .border_color(theme::BORDER_SUBTLE)
                .shadow_2xl()
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .size_16()
                        .rounded_full()
                        .bg(theme::ACCENT_BLUE_SOFT)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path("icons/upload.svg")
                                .size_8()
                                .text_color(theme::ACCENT_BLUE_LIGHT),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT_WHITE)
                                .child("松开鼠标即可打开"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::TEXT_MUTED)
                                .child("直接进入极速看图与胶片导轨模式"),
                        ),
                ),
        )
}

fn render_toast(msg: String) -> impl IntoElement {
    div()
        .absolute()
        .top(px(56.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .px_4()
                .py_2()
                .bg(theme::CARD_BG_STRONG)
                .rounded_full()
                .border_1()
                .border_color(theme::BORDER_SUBTLE)
                .shadow_2xl()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    svg()
                        .path("icons/check.svg")
                        .size_4()
                        .text_color(theme::EMERALD_400),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::TEXT_WHITE)
                        .child(SharedString::from(msg)),
                ),
        )
}
