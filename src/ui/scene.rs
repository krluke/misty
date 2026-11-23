//! 出力別 UI scene registry。
//!
//! 各出力は独立した DOM engine を持ち、hover / focus / scroll / text input の
//! 状態をその scene 内に保持する。キーボードと IME の delivery target は、
//! registry 全体で常に一つだけ (`focused`) とする。
//!
//! registry の内部 key には出力名ではなく [`WeakOutput`] を使う。出力名は
//! 再接続時に再利用され得るので、scene identity としては不十分である。

use std::collections::{HashMap, HashSet};

use smithay::output::{Output, WeakOutput};

use crate::overlay::OutputOverlay;

use super::blitz::BlitzEngine;
use super::{UiElementEvent, UiEngine, UiHit, UiImeEvent, UiKey};

/// 出力 scene の世代 ID。
///
/// unplug 後の replug では同じ出力名でも新しい ID を発行する。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct SceneId(u64);

impl SceneId {
    /// JSON へ公開する数値 ID。
    pub(crate) fn value(self) -> u64 {
        self.0
    }
}

/// scene 所属の出力 context 付き DOM イベント。
#[derive(Debug)]
pub(crate) struct UiSceneEvent {
    pub(crate) output: String,
    pub(crate) scene_id: SceneId,
    pub(crate) event: UiElementEvent,
}

/// hover 更新結果。events には出力 context が付く。
#[derive(Debug, Default)]
pub(crate) struct UiSceneHover {
    pub(crate) changed: bool,
    pub(crate) events: Vec<UiSceneEvent>,
}

/// focus 更新結果。
#[derive(Debug, Default)]
pub(crate) struct UiSceneFocus {
    pub(crate) events: Vec<UiSceneEvent>,
    pub(crate) wants_keyboard: bool,
}

/// DOM focus 更新結果。
#[derive(Debug, Default)]
pub(crate) struct UiSceneDomFocus {
    pub(crate) events: Vec<UiSceneEvent>,
    pub(crate) changed: bool,
}

/// focused scene の IME 関連情報。
#[derive(Debug)]
pub(crate) struct FocusedSceneInfo {
    pub(crate) id: SceneId,
    pub(crate) caret: Option<(f32, f32, f32, f32)>,
    pub(crate) surrounding: Option<(String, usize, usize)>,
}

/// output detach の結果。
#[derive(Debug)]
pub(crate) struct DetachResult {
    pub(crate) scene_id: SceneId,
    pub(crate) output_name: String,
    pub(crate) was_focused: bool,
    pub(crate) was_hovered: bool,
}

/// hit test 結果と scene context。
#[derive(Debug)]
pub(crate) struct UiSceneHit {
    pub(crate) output: String,
    pub(crate) scene_id: SceneId,
    pub(crate) hit: UiHit,
}

/// `/api/debug` へ公開する scene summary。
#[derive(Debug)]
pub(crate) struct UiSceneDebug {
    pub(crate) output: String,
    pub(crate) scene_id: u64,
    pub(crate) html_hash: u64,
    pub(crate) has_texture: bool,
    pub(crate) animating: bool,
    pub(crate) frames: u64,
    pub(crate) focused: bool,
    pub(crate) hovered: bool,
    pub(crate) wants_keyboard: bool,
    pub(crate) has_document: bool,
    /// focused text の UTF-8 byte length。内容そのものは公開しない。
    pub(crate) focused_text_len: Option<usize>,
}

/// 出力 1 つ分の interactive UI scene。
pub(crate) struct UiScene {
    pub(crate) id: SceneId,
    pub(crate) output: WeakOutput,
    pub(crate) output_name: String,
    /// この出力専用の DOM / hover / focus / scroll / editor state。
    pub(crate) engine: BlitzEngine,
    /// この出力専用の texture / hash / animation state。
    pub(crate) render: OutputOverlay,
}

/// 出力別 UI scene registry。
#[derive(Default)]
pub(crate) struct UiSceneRegistry {
    scenes: HashMap<WeakOutput, UiScene>,
    /// キーボードと IME を受け取る唯一の scene。
    focused: Option<WeakOutput>,
    /// 現在 pointer が hovering している scene。
    hovered: Option<WeakOutput>,
    /// 新しい scene が使う相対資産の base URI。
    base_url: Option<String>,
    next_id: u64,
}

impl UiSceneRegistry {
    /// 出力を scene registry へ追加する。同じ output identity は idempotent。
    pub(crate) fn attach(&mut self, output: &Output) -> SceneId {
        let weak = output.downgrade();
        if let Some(scene) = self.scenes.get(&weak) {
            return scene.id;
        }

        self.next_id = self.next_id.saturating_add(1);
        let id = SceneId(self.next_id);
        let mut engine = BlitzEngine::new();
        engine.set_base_url(self.base_url.clone());
        self.scenes.insert(
            weak.clone(),
            UiScene {
                id,
                output: weak.clone(),
                output_name: output.name(),
                engine,
                render: OutputOverlay::default(),
            },
        );
        id
    }

    /// Space上のlive出力と registry を同期する。
    ///
    /// 新規出力には scene を作り、removed/unmapped出力の scene は DOM と
    /// texture ごと破棄する。返り値は破棄された scene の情報。
    pub(crate) fn sync_outputs(&mut self, outputs: &[Output]) -> Vec<DetachResult> {
        let live: HashSet<WeakOutput> = outputs.iter().map(Output::downgrade).collect();
        let stale: Vec<WeakOutput> = self
            .scenes
            .keys()
            .filter(|weak| !live.contains(*weak))
            .cloned()
            .collect();
        let mut detached = Vec::with_capacity(stale.len());
        for weak in stale {
            if let Some(scene) = self.scenes.remove(&weak) {
                let was_focused = self.focused.as_ref() == Some(&weak);
                let was_hovered = self.hovered.as_ref() == Some(&weak);
                if was_focused {
                    self.focused = None;
                }
                if was_hovered {
                    self.hovered = None;
                }
                detached.push(DetachResult {
                    scene_id: scene.id,
                    output_name: scene.output_name,
                    was_focused,
                    was_hovered,
                });
            }
        }
        for output in outputs {
            self.attach(output);
        }
        detached
    }

    /// 出力 scene を破棄する。focus / hover / texture / DOM state も同時に消える。
    #[cfg(test)]
    pub(crate) fn detach(&mut self, output: &Output) -> Option<DetachResult> {
        let weak = output.downgrade();
        let scene = self.scenes.remove(&weak)?;
        let was_focused = self.focused.as_ref() == Some(&weak);
        let was_hovered = self.hovered.as_ref() == Some(&weak);
        if was_focused {
            self.focused = None;
        }
        if was_hovered {
            self.hovered = None;
        }
        Some(DetachResult {
            scene_id: scene.id,
            output_name: scene.output_name,
            was_focused,
            was_hovered,
        })
    }

    /// 全 scene と今後作成する scene の relative asset base URL を更新する。
    pub(crate) fn set_base_url(&mut self, base_url: Option<String>) {
        self.base_url = base_url.clone();
        for scene in self.scenes.values_mut() {
            scene.engine.set_base_url(base_url.clone());
        }
    }

    /// 出力 identity に紐づく scene ID。
    pub(crate) fn scene_id(&self, output: &Output) -> Option<SceneId> {
        self.scenes.get(&output.downgrade()).map(|scene| scene.id)
    }

    /// scene を読み取り参照する。
    pub(crate) fn scene(&self, output: &Output) -> Option<&UiScene> {
        self.scenes.get(&output.downgrade())
    }

    /// scene を可変参照する。
    pub(crate) fn scene_mut(&mut self, output: &Output) -> Option<&mut UiScene> {
        self.scenes.get_mut(&output.downgrade())
    }

    /// 出力名から一意な live output を返す。
    ///
    /// 同名が複数ある場合は ambiguous として None を返す。
    pub(crate) fn output_by_name(&self, name: &str) -> Option<Output> {
        let mut matches = self
            .scenes
            .values()
            .filter(|scene| scene.output_name == name)
            .map(|scene| scene.output.upgrade());
        let first = matches.next()??;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    /// registry内のscene数。
    pub(crate) fn scene_count(&self) -> usize {
        self.scenes.len()
    }

    /// scene が 1 つだけの場合 その出力。
    #[cfg(test)]
    pub(crate) fn only_output(&self) -> Option<Output> {
        if self.scenes.len() != 1 {
            return None;
        }
        self.scenes.values().next()?.output.upgrade()
    }

    /// 現在の global DOM focus を持つ scene。
    pub(crate) fn focused_output(&self) -> Option<Output> {
        self.focused.as_ref()?.upgrade()
    }

    /// 現在の global DOM focus scene ID。
    pub(crate) fn focused_id(&self) -> Option<SceneId> {
        self.focused
            .as_ref()
            .and_then(|weak| self.scenes.get(weak))
            .map(|scene| scene.id)
    }

    /// focused scene が keyboard / IME を受け取るか。
    pub(crate) fn focused_wants_keyboard(&self) -> bool {
        self.focused
            .as_ref()
            .and_then(|weak| self.scenes.get(weak))
            .map(|scene| scene.engine.wants_keyboard())
            .unwrap_or(false)
    }

    /// focused scene だけへ key を配送する。
    pub(crate) fn handle_focused_key(&mut self, key: &UiKey) -> bool {
        let Some(weak) = self.focused.clone() else {
            return false;
        };
        let Some(scene) = self.scenes.get_mut(&weak) else {
            self.focused = None;
            return false;
        };
        scene.engine.handle_key(key)
    }

    /// target scene だけへ IME event を配送する。
    ///
    /// focus が移動した後の stale event は focused scene と一致しないため捨てられる。
    pub(crate) fn handle_ime(&mut self, target: SceneId, event: UiImeEvent) -> bool {
        if self.focused_id() != Some(target) {
            return false;
        }
        let Some(weak) = self.focused.clone() else {
            return false;
        };
        let Some(scene) = self.scenes.get_mut(&weak) else {
            self.focused = None;
            return false;
        };
        scene.engine.handle_ime(event);
        true
    }

    /// focused scene の IME context。
    pub(crate) fn focused_info(&self) -> Option<FocusedSceneInfo> {
        let weak = self.focused.as_ref()?;
        let scene = self.scenes.get(weak)?;
        Some(FocusedSceneInfo {
            id: scene.id,
            caret: scene.engine.caret_rect(),
            surrounding: scene.engine.surrounding_text(),
        })
    }

    /// output-local 座標の要素へ focus を移す。
    ///
    /// 別出力へ移る場合は旧 scene の DOM focus を必ず解除し、global focus は
    /// 一つのまま維持する。interactive 要素でない場所へのクリックでは、
    /// focused scene の focus も解除する。
    pub(crate) fn focus_at(&mut self, output: &Output, px: f32, py: f32) -> UiSceneFocus {
        let target_weak = output.downgrade();
        let Some(target) = self.scenes.get(&target_weak) else {
            return UiSceneFocus::default();
        };
        let target_id = target.id;
        let target_name = target.output_name.clone();
        let interactive = target
            .engine
            .hit(px, py)
            .map(|hit| hit.interactive)
            .unwrap_or(false);
        let mut result = UiSceneFocus::default();

        if !interactive {
            // target自身に古いfocusがあれば解除する。
            if let Some(target) = self.scenes.get_mut(&target_weak) {
                if let Some(event) = target.engine.clear_focus_ui() {
                    result.events.push(UiSceneEvent {
                        output: target_name.clone(),
                        scene_id: target_id,
                        event,
                    });
                }
            }
            // global focus が別 scene ならそちらも解除する。
            if let Some(old_weak) = self.focused.take() {
                if old_weak != target_weak {
                    if let Some(old) = self.scenes.get_mut(&old_weak) {
                        if let Some(event) = old.engine.clear_focus_ui() {
                            result.events.push(UiSceneEvent {
                                output: old.output_name.clone(),
                                scene_id: old.id,
                                event,
                            });
                        }
                    }
                }
            }
            result.wants_keyboard = false;
            return result;
        }

        let (target_events, target_has_focus) = {
            let target = self.scenes.get_mut(&target_weak).expect("target scene");
            let events = target.engine.focus_at(px, py);
            let has_focus = target.engine.has_focus();
            (events, has_focus)
        };

        if target_has_focus {
            if let Some(old_weak) = self.focused.clone() {
                if old_weak != target_weak {
                    if let Some(old) = self.scenes.get_mut(&old_weak) {
                        if let Some(event) = old.engine.clear_focus_ui() {
                            result.events.push(UiSceneEvent {
                                output: old.output_name.clone(),
                                scene_id: old.id,
                                event,
                            });
                        }
                    }
                }
            }
            self.focused = Some(target_weak.clone());
        }

        for event in target_events {
            result.events.push(UiSceneEvent {
                output: target_name.clone(),
                scene_id: target_id,
                event,
            });
        }
        result.wants_keyboard = self.focused_wants_keyboard();
        result
    }

    /// global DOM focus を解除する。
    pub(crate) fn clear_focus(&mut self) -> Vec<UiSceneEvent> {
        let Some(weak) = self.focused.take() else {
            return Vec::new();
        };
        let Some(mut scene) = self.scenes.remove(&weak) else {
            return Vec::new();
        };
        let event = scene.engine.clear_focus_ui().map(|event| UiSceneEvent {
            output: scene.output_name.clone(),
            scene_id: scene.id,
            event,
        });
        self.scenes.insert(weak, scene);
        event.into_iter().collect()
    }

    /// 全 scene の DOM focus を解除する (global source 差し替え時)。
    pub(crate) fn clear_all_focus(&mut self) -> Vec<UiSceneEvent> {
        self.focused = None;
        let mut events = Vec::new();
        for scene in self.scenes.values_mut() {
            if let Some(event) = scene.engine.clear_focus_ui() {
                events.push(UiSceneEvent {
                    output: scene.output_name.clone(),
                    scene_id: scene.id,
                    event,
                });
            }
        }
        events
    }

    /// `Nexus.dom.focus()` を scene-local に適用する。
    pub(crate) fn dom_focus(&mut self, output: &Output, selector: &str) -> UiSceneDomFocus {
        let target_weak = output.downgrade();
        let Some(mut target) = self.scenes.remove(&target_weak) else {
            return UiSceneDomFocus::default();
        };
        let changed = target.engine.dom_focus(selector);
        let mut result = UiSceneDomFocus {
            changed,
            ..Default::default()
        };
        if changed {
            if let Some(old_weak) = self.focused.clone() {
                if old_weak != target_weak {
                    if let Some(mut old) = self.scenes.remove(&old_weak) {
                        if let Some(event) = old.engine.clear_focus_ui() {
                            result.events.push(UiSceneEvent {
                                output: old.output_name.clone(),
                                scene_id: old.id,
                                event,
                            });
                        }
                        self.scenes.insert(old_weak, old);
                    }
                }
            }
            self.focused = Some(target_weak.clone());
        }
        self.scenes.insert(target_weak, target);
        result
    }

    /// output-local 座標の hit test。
    pub(crate) fn hit(&self, output: &Output, px: f32, py: f32) -> Option<UiHit> {
        self.scenes
            .get(&output.downgrade())
            .and_then(|scene| scene.engine.hit(px, py))
    }

    /// output-local 座標の hit test と scene context。
    pub(crate) fn hit_context(&self, output: &Output, px: f32, py: f32) -> Option<UiSceneHit> {
        let scene = self.scenes.get(&output.downgrade())?;
        let hit = scene.engine.hit(px, py)?;
        Some(UiSceneHit {
            output: scene.output_name.clone(),
            scene_id: scene.id,
            hit,
        })
    }

    /// pointer を target scene へ routing し、hover を更新する。
    ///
    /// 出力境界を越えると旧 scene の hover を解除してから新 scene を更新する。
    pub(crate) fn hover_to(&mut self, output: Option<&Output>, px: f32, py: f32) -> UiSceneHover {
        let target_weak = output.map(Output::downgrade);
        let mut result = UiSceneHover::default();

        if let Some(old_weak) = self.hovered.clone() {
            if target_weak.as_ref() != Some(&old_weak) {
                if let Some(mut old) = self.scenes.remove(&old_weak) {
                    let cleared = old.engine.clear_hover_ui();
                    result.changed |= cleared.changed;
                    for event in cleared.events {
                        result.events.push(UiSceneEvent {
                            output: old.output_name.clone(),
                            scene_id: old.id,
                            event,
                        });
                    }
                    self.scenes.insert(old_weak, old);
                }
                self.hovered = None;
            }
        }

        let Some(target_weak) = target_weak else {
            return result;
        };
        let Some(mut target) = self.scenes.remove(&target_weak) else {
            return result;
        };
        let hovered = target.engine.hover_to(px, py);
        result.changed |= hovered.changed;
        for event in hovered.events {
            result.events.push(UiSceneEvent {
                output: target.output_name.clone(),
                scene_id: target.id,
                event,
            });
        }
        self.hovered = Some(target_weak.clone());
        self.scenes.insert(target_weak, target);
        result
    }

    /// output-local 座標の scene だけを scroll する。
    pub(crate) fn scroll_at(
        &mut self,
        output: &Output,
        px: f32,
        py: f32,
        dx: f64,
        dy: f64,
    ) -> bool {
        let Some(scene) = self.scenes.get_mut(&output.downgrade()) else {
            return false;
        };
        scene.engine.scroll_at(px, py, dx, dy)
    }

    /// scene の document を必要時だけ生成・更新する。
    ///
    /// headless backend は physical render を行わないため、DOM API と input
    /// routing の regression でも document を準備できる。
    pub(crate) fn ensure_document(
        &mut self,
        output: &Output,
        html: &str,
        width: u32,
        height: u32,
        scale: f64,
    ) -> bool {
        let weak = output.downgrade();
        let Some(mut scene) = self.scenes.remove(&weak) else {
            return false;
        };
        let changed = scene
            .engine
            .ensure_html(html, width, height, scale)
            .unwrap_or(false);
        if changed && self.focused.as_ref() == Some(&weak) {
            self.focused = None;
        }
        self.scenes.insert(weak, scene);
        changed
    }

    /// 既定オーバーレイの窓数と時計をdocument内で更新する。
    ///
    /// source HTMLは固定のままtext nodeだけを差し替えるため、focused element、
    /// text input、IME targetを維持する。
    pub(crate) fn update_default_status(
        &mut self,
        output: &Output,
        window_count: usize,
        clock: &str,
    ) -> bool {
        let Some(scene) = self.scenes.get_mut(&output.downgrade()) else {
            return false;
        };
        let window_count = format!("{window_count} window(s)");
        let mut changed = false;
        changed |= scene
            .engine
            .dom_set_text("#nexus-window-count", &window_count);
        changed |= scene.engine.dom_set_text("#nexus-clock", clock);
        changed
    }

    /// output scene が document を持つか。
    pub(crate) fn has_document(&self, output: &Output) -> bool {
        self.scenes
            .get(&output.downgrade())
            .map(|scene| scene.engine.has_document())
            .unwrap_or(false)
    }

    /// focused scene の document が source / size 変更で失われたか確認する。
    pub(crate) fn reconcile_focus(&mut self) -> bool {
        let Some(weak) = self.focused.clone() else {
            return false;
        };
        let valid = self
            .scenes
            .get(&weak)
            .map(|scene| scene.engine.has_focus())
            .unwrap_or(false);
        if !valid {
            self.focused = None;
        }
        !valid
    }

    /// 全 scene を再描画対象にする。
    pub(crate) fn mark_dirty(&mut self) {
        for scene in self.scenes.values_mut() {
            scene.render.dirty = true;
        }
    }

    /// 指定出力だけを再描画対象にする。
    pub(crate) fn mark_dirty_output(&mut self, output: &Output) {
        if let Some(scene) = self.scenes.get_mut(&output.downgrade()) {
            scene.render.dirty = true;
        }
    }

    /// 指定出力名だけを再描画対象にする。
    pub(crate) fn mark_dirty_output_name(&mut self, name: &str) {
        for scene in self.scenes.values_mut() {
            if scene.output_name == name {
                scene.render.dirty = true;
            }
        }
    }

    /// いずれかの scene がアニメーション中か。
    pub(crate) fn any_animating(&self) -> bool {
        self.scenes.values().any(|scene| scene.render.animating)
    }

    /// texture を持つ scene 数。
    pub(crate) fn texture_count(&self) -> usize {
        self.scenes
            .values()
            .filter(|scene| scene.render.tex.is_some())
            .count()
    }

    /// render 中に registry から scene を取り出す。
    pub(crate) fn take_scene(&mut self, output: &Output) -> Option<UiScene> {
        self.scenes.remove(&output.downgrade())
    }

    /// render 後に scene を registry へ戻す。
    pub(crate) fn put_scene(&mut self, scene: UiScene) {
        self.scenes.insert(scene.output.clone(), scene);
    }

    /// 診断用 scene summary。
    pub(crate) fn debug_scenes(&self) -> Vec<UiSceneDebug> {
        let mut scenes: Vec<_> = self
            .scenes
            .values()
            .map(|scene| UiSceneDebug {
                output: scene.output_name.clone(),
                scene_id: scene.id.value(),
                html_hash: scene.render.html_hash,
                has_texture: scene.render.tex.is_some(),
                animating: scene.render.animating,
                frames: scene.render.frame,
                focused: self.focused.as_ref() == Some(&scene.output),
                hovered: self.hovered.as_ref() == Some(&scene.output),
                wants_keyboard: scene.engine.wants_keyboard(),
                has_document: scene.engine.has_document(),
                focused_text_len: scene.engine.focused_text().map(|text| text.len()),
            })
            .collect();
        scenes.sort_by(|a, b| a.output.cmp(&b.output));
        scenes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::UiMods;
    use smithay::output::{PhysicalProperties, Subpixel};

    fn output(name: &str) -> Output {
        Output::new(
            name.to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Nexus".into(),
                model: "Test".into(),
            },
        )
    }

    fn input_html(id: &str) -> String {
        format!(
            r#"<style>body{{margin:0}}input{{font-size:16px;width:80px;height:24px}}</style>
               <input id="{id}" data-nexus="field-{id}">"#
        )
    }

    fn key(text: &str) -> UiKey {
        UiKey {
            text: Some(text.to_string()),
            named: None,
            mods: UiMods::default(),
        }
    }

    #[test]
    fn dom_and_text_input_are_independent_per_output() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);

        let focus = scenes.focus_at(&a, 8.0, 8.0);
        assert!(focus.wants_keyboard);
        assert!(scenes.handle_focused_key(&key("x")));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("x")
        );
        assert_eq!(
            scenes.scene_for_test(&b).engine.focused_text().as_deref(),
            None
        );

        // B 側の document を A と共有していないため、selector も独立。
        assert!(scenes.dom_focus(&b, "#b").changed);
        assert!(!scenes.dom_focus(&a, "#b").changed);
    }

    #[test]
    fn global_focus_transfers_and_clears_previous_scene() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);

        scenes.focus_at(&a, 8.0, 8.0);
        let id_a = scenes.scene_id(&a).unwrap();
        let id_b = scenes.scene_id(&b).unwrap();
        let moved = scenes.focus_at(&b, 8.0, 8.0);
        assert!(moved
            .events
            .iter()
            .any(|event| { event.scene_id == id_a && event.event.kind == "blur" }));
        assert!(moved
            .events
            .iter()
            .any(|event| { event.scene_id == id_b && event.event.kind == "focus" }));
        assert_eq!(scenes.focused_id(), Some(id_b));
        assert!(scenes.focused_wants_keyboard());

        // key は B だけへ入る。
        assert!(scenes.handle_focused_key(&key("b")));
        assert_eq!(scenes.scene_for_test(&a).engine.focused_text(), None);
        assert_eq!(
            scenes.scene_for_test(&b).engine.focused_text().as_deref(),
            Some("b")
        );
    }

    #[test]
    fn hover_switch_emits_leave_before_enter_with_output_context() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        let html = r#"<div style="width:40px;height:40px" data-nexus="button"></div>"#;
        scenes.ensure_document(&a, html, 50, 50, 1.0);
        scenes.ensure_document(&b, html, 50, 50, 1.0);

        scenes.hover_to(Some(&a), 10.0, 10.0);
        let moved = scenes.hover_to(Some(&b), 10.0, 10.0);
        assert!(moved
            .events
            .iter()
            .any(|event| { event.output == "A" && event.event.kind == "leave" }));
        assert!(moved
            .events
            .iter()
            .any(|event| { event.output == "B" && event.event.kind == "enter" }));
    }

    #[test]
    fn scroll_state_is_independent_per_output() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        let html = r#"<style>body{margin:0}#c{width:40px;height:40px;overflow:auto}
            #a{width:40px;height:80px;background:#f00}#b{width:40px;height:80px;background:#00f}</style>
            <div id="c" data-nexus="scroll"><div id="a"></div><div id="b"></div></div>"#;
        scenes.ensure_document(&a, html, 50, 50, 1.0);
        scenes.ensure_document(&b, html, 50, 50, 1.0);

        assert!(scenes.scroll_at(&a, 10.0, 10.0, 0.0, -40.0));
        assert_eq!(
            scenes
                .scene_for_test(&a)
                .engine
                .element_scroll_offset("#c")
                .map(|offset| offset.1),
            Some(40.0)
        );
        assert_eq!(
            scenes
                .scene_for_test(&b)
                .engine
                .element_scroll_offset("#c")
                .map(|offset| offset.1),
            Some(0.0)
        );
    }

    #[test]
    fn ime_event_is_applied_only_to_its_target_scene() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let id_a = scenes.scene_id(&a).unwrap();
        let id_b = scenes.scene_id(&b).unwrap();

        assert!(scenes.handle_ime(id_a, UiImeEvent::Commit("あ".into())));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("あ")
        );
        assert!(!scenes.handle_ime(id_b, UiImeEvent::Commit("x".into())));
        assert_eq!(scenes.scene_for_test(&b).engine.focused_text(), None);
    }

    #[test]
    fn default_status_update_preserves_focus_and_ime_target() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        let html = r#"<style>body{margin:0}input{font-size:16px;width:80px;height:24px}</style>
            <input id="a" data-nexus="field-a">
            <span id="nexus-window-count">0 window(s)</span>
            <span id="nexus-clock">--:--</span>"#;
        scenes.ensure_document(&a, html, 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        assert!(scenes.handle_focused_key(&key("x")));
        let id = scenes.scene_id(&a).unwrap();

        // 時計など既定statusはdocumentを破棄せずin-place更新する。
        assert!(scenes.update_default_status(&a, 2, "12:34"));
        assert!(!scenes.update_default_status(&a, 2, "12:34"));
        assert_eq!(scenes.focused_id(), Some(id));
        assert!(scenes.focused_wants_keyboard());
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("x")
        );
        assert!(scenes.handle_ime(id, UiImeEvent::Commit("あ".into())));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("xあ")
        );

        // 同一sourceの再確認もdocumentを破棄しない。
        assert!(!scenes.ensure_document(&a, html, 100, 40, 1.0));
        assert_eq!(scenes.focused_id(), Some(id));
        assert!(scenes.focused_wants_keyboard());
    }

    #[test]
    fn document_replacement_clears_only_the_changed_scene_focus() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let id_a = scenes.scene_id(&a).unwrap();

        // B のdocumentを差し替えてもAのglobal focus/IME targetは残る。
        assert!(scenes.ensure_document(&b, &input_html("b2"), 100, 40, 1.0));
        assert_eq!(scenes.focused_id(), Some(id_a));
        assert!(scenes.focused_wants_keyboard());

        // focused A のsource変更はdocumentを破棄し、global focusとIME targetを
        // 解除する。古いscene IDへ届いても再適用してはいけない。
        assert!(scenes.ensure_document(&a, &input_html("a2"), 100, 40, 1.0));
        assert_eq!(scenes.focused_id(), None);
        assert!(!scenes.focused_wants_keyboard());
        assert!(!scenes.handle_ime(id_a, UiImeEvent::Commit("x".into())));
        assert_eq!(scenes.scene_for_test(&a).engine.focused_text(), None);

        // size変更も同じdocument lifecycleとしてfocusを失う。
        scenes.focus_at(&a, 8.0, 8.0);
        let id_a = scenes.scene_id(&a).unwrap();
        assert!(scenes.ensure_document(&a, &input_html("a2"), 120, 40, 1.0));
        assert_eq!(scenes.focused_id(), None);
        assert!(!scenes.handle_ime(id_a, UiImeEvent::Commit("y".into())));
    }

    #[test]
    fn live_output_sync_destroys_detached_scene_and_creates_new_identity() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.sync_outputs(&[a.clone(), b.clone()]);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let old_a = scenes.scene_id(&a).unwrap();

        let detached = scenes.sync_outputs(std::slice::from_ref(&b));
        assert_eq!(detached.len(), 1);
        assert_eq!(detached[0].scene_id, old_a);
        assert!(detached[0].was_focused);
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.scene_id(&a), None);

        let replacement = output("A");
        scenes.sync_outputs(&[b, replacement.clone()]);
        let new_a = scenes.scene_id(&replacement).unwrap();
        assert_ne!(old_a, new_a);
        assert_eq!(scenes.scene_count(), 2);
    }

    #[test]
    fn detach_destroys_state_and_replug_gets_new_scene_id() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        let old_id = scenes.attach(&a);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        assert!(scenes.focused_wants_keyboard());

        let detached = scenes.detach(&a).expect("detach");
        assert!(detached.was_focused);
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.only_output(), None);

        let replacement = output("A");
        let new_id = scenes.attach(&replacement);
        assert_ne!(old_id, new_id);
        assert_eq!(scenes.scene_id(&replacement), Some(new_id));
    }

    #[test]
    fn same_named_outputs_keep_independent_scenes() {
        let a = output("same");
        let b = output("same");
        let mut scenes = UiSceneRegistry::default();
        let id_a = scenes.attach(&a);
        let id_b = scenes.attach(&b);
        assert_ne!(id_a, id_b);
        assert_eq!(scenes.output_by_name("same"), None);
    }

    impl UiSceneRegistry {
        fn scene_for_test(&self, output: &Output) -> &UiScene {
            self.scenes.get(&output.downgrade()).expect("scene")
        }
    }
}
