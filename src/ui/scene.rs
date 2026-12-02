//! 出力別 UI scene registry。
//!
//! 各出力は独立した DOM engine を持ち、hover / focus / scroll / text input の
//! 状態をその scene 内に保持する。キーボードと IME の delivery target は、
//! registry 全体で常に一つだけ (`focused`) とする。
//!
//! registry の内部 key には出力名ではなく [`WeakOutput`] を使う。出力名は
//! 再接続時に再利用され得るので、scene identity としては不十分である。

use std::collections::{HashMap, HashSet};

use blitz_dom::NodeId;
use smithay::output::{Output, WeakOutput};
use smithay::utils::{Physical, Rectangle};

use crate::overlay::OutputOverlay;

use super::blitz::{BlitzEngine, UiImageInfo};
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

    /// unit test用のID生成。
    #[cfg(test)]
    pub(crate) fn test(value: u64) -> Self {
        Self(value)
    }
}

/// IME delivery target。
///
/// `scene_id` だけでは同一scene内の別inputへ移ったtransactionを区別できない。
/// `generation` はfocused DOM要素が変わるたびに更新される。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct UiImeTarget {
    pub(crate) scene_id: SceneId,
    pub(crate) generation: u64,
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
    pub(crate) target: UiImeTarget,
    pub(crate) caret: Option<(f32, f32, f32, f32)>,
    pub(crate) surrounding: Option<(String, usize, usize)>,
}

/// scene の識別子 (debug / 画像サマリ用)。
///
/// overlay / layer / 窓装飾を同じ key 構造で表す。`layer` と `decoration` は
/// 排他 (どちらも None なら overlay)。
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct SceneRef {
    pub(crate) output: String,
    pub(crate) layer: Option<String>,
    /// 窓装飾 scene の対象 window id。
    pub(crate) decoration: Option<u32>,
    /// 通知 scene の対象通知 id。
    pub(crate) notification: Option<String>,
    /// タイル scene の対象タイル id。
    pub(crate) tile: Option<String>,
}

/// output detach の結果。
#[derive(Debug)]
pub(crate) struct DetachResult {
    pub(crate) scene_id: SceneId,
    pub(crate) output_name: String,
    /// 破棄されたlayerの id。overlay なら None。
    pub(crate) layer: Option<String>,
    /// 破棄された窓装飾 scene の window id。其它なら None。
    pub(crate) decoration: Option<u32>,
    /// 破棄された通知 scene の通知 id。其它なら None。
    pub(crate) notification: Option<String>,
    /// 破棄されたタイル scene のタイル id。其它なら None。
    pub(crate) tile: Option<String>,
    pub(crate) was_focused: bool,
    pub(crate) was_hovered: bool,
}

/// 窓装飾 scene の描画/入力設定。
///
/// [`UiSceneRegistry::ensure_decoration_document`] へ渡す。
#[derive(Clone, Copy, Debug)]
pub(crate) struct DecorationSceneSpec<'a> {
    /// 装飾 HTML。
    pub(crate) html: &'a str,
    /// 装飾 viewport (出力local物理px)。窓 + inset*2。
    pub(crate) rect: Rectangle<i32, Physical>,
    /// client が所有する領域 (窓本体)。この領域の pointer は client へ素通し。
    pub(crate) inner: Option<Rectangle<i32, Physical>>,
    /// output scale。
    pub(crate) scale: f64,
    /// pointer 入力を受け付けるか。
    pub(crate) accepts_input: bool,
}

/// hit test 結果と scene context。
#[derive(Debug)]
pub(crate) struct UiSceneHit {
    pub(crate) output: String,
    pub(crate) scene_id: SceneId,
    pub(crate) hit: UiHit,
}

/// DOM mutation / timeline の対象 scene。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SceneTarget<'a> {
    /// 出力全体の overlay scene。
    Overlay,
    /// 出力別 layer scene (id)。
    Layer(&'a str),
    /// 窓装飾 scene (window id)。
    Decoration(u32),
    /// タイル scene (タイル id)。
    Tile(&'a str),
}

/// `/api/debug` へ公開する scene summary。
#[derive(Debug)]
pub(crate) struct UiSceneDebug {
    pub(crate) output: String,
    pub(crate) scene_id: u64,
    /// layer の id。overlay なら None。
    pub(crate) layer: Option<String>,
    /// 窓装飾 scene の対象 window id。其它なら None。
    pub(crate) decoration: Option<u32>,
    /// 通知 scene の対象通知 id。其它なら None。
    pub(crate) notification: Option<String>,
    /// タイル scene の対象タイル id。其它なら None。
    pub(crate) tile: Option<String>,
    pub(crate) html_hash: u64,
    pub(crate) has_texture: bool,
    pub(crate) animating: bool,
    pub(crate) frames: u64,
    pub(crate) focused: bool,
    pub(crate) hovered: bool,
    pub(crate) wants_keyboard: bool,
    pub(crate) has_document: bool,
    /// interactive scene の canonical viewport (physical px, scale)。
    pub(crate) viewport_width: u32,
    pub(crate) viewport_height: u32,
    pub(crate) viewport_scale: f64,
    /// focused text の UTF-8 byte length。内容そのものは公開しない。
    pub(crate) focused_text_len: Option<usize>,
}

/// scene の種別。出力ごとに overlay は1つ、layer は複数、窓装飾は窓ごと、
/// 通知は通知ごと、タイル (E-1c) はタイルごと。
///
/// overlay は出力全体を覆う。layer は出力の端に固定した帯/パネル。
/// 窓装飾は窓の周囲に敷く frame。
/// 通知 (E-5) は出力の右下に段積みする OSD で、**overlay より前面**。
/// タイル (E-1c) は JS が指定した矩形に置く HTML scene で、**窓より背面**。
/// (z-order: `background → tile → decoration → window → layer → overlay → notification`)
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum SceneSlot {
    /// 出力全体のオーバーレイ。
    Overlay,
    /// 出力に固定されたlayer (id で識別)。
    Layer(String),
    /// 窓ごとの装飾 scene (window id で識別)。
    Decoration(u32),
    /// 通知 scene (通知 id で識別)。
    Notification(String),
    /// タイル scene (タイル id で識別)。
    Tile(String),
}

impl SceneSlot {
    /// layer の id。overlay / 窓装飾 / 通知 / タイルなら None。
    pub(crate) fn layer_id(&self) -> Option<&str> {
        match self {
            SceneSlot::Layer(id) => Some(id),
            _ => None,
        }
    }

    /// 通知の id。其它なら None。
    pub(crate) fn notification_id(&self) -> Option<&str> {
        match self {
            SceneSlot::Notification(id) => Some(id.as_str()),
            _ => None,
        }
    }

    /// タイルの id。其它なら None。
    pub(crate) fn tile_id(&self) -> Option<&str> {
        match self {
            SceneSlot::Tile(id) => Some(id.as_str()),
            _ => None,
        }
    }

    /// 窓装飾 scene の window id。其它なら None。
    pub(crate) fn decoration_window(&self) -> Option<u32> {
        match self {
            SceneSlot::Decoration(id) => Some(*id),
            _ => None,
        }
    }

    /// scene の識別子 (debug / 画像サマリ用)。
    fn scene_ref(&self, output: &str) -> SceneRef {
        SceneRef {
            output: output.to_string(),
            layer: self.layer_id().map(str::to_string),
            decoration: self.decoration_window(),
            notification: self.notification_id().map(str::to_string),
            tile: self.tile_id().map(str::to_string),
        }
    }
}

/// registry の内部 key。出力 identity と scene 種別の組。
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct SceneKey {
    output: WeakOutput,
    slot: SceneSlot,
}

/// 出力 1 つ分の interactive UI scene。
pub(crate) struct UiScene {
    pub(crate) id: SceneId,
    pub(crate) output: WeakOutput,
    pub(crate) output_name: String,
    /// scene の種別 (overlay / layer)。
    pub(crate) slot: SceneSlot,
    /// scene の作成順。大きいものほど前面 (layer の z-order と描画順に使う)。
    pub(crate) seq: u64,
    /// scene の描画領域 (transform前のsource physical px)。
    pub(crate) rect: Rectangle<i32, Physical>,
    /// client が所有する領域 (出力local physical px)。
    ///
    /// 窓装飾 scene では「窓本体」の矩形。装飾は窓より背面に描画される
    /// ため、この領域の pointer は client へ素通しする (装飾は枠の
    /// inset 領域だけ input を受け付ける)。
    pub(crate) inner: Option<Rectangle<i32, Physical>>,
    /// pointer / keyboard 入力を受け付けるか。
    ///
    /// overlay は常に true。layer は `input:false` のとき入力を受け付けない
    /// (装飾だけの帯が配下のクリックを奪わない)。
    pub(crate) accepts_input: bool,
    /// この出力専用の DOM / hover / focus / scroll / editor state。
    pub(crate) engine: BlitzEngine,
    /// この出力専用の texture / hash / animation state。
    pub(crate) render: OutputOverlay,
}

impl UiScene {
    /// output-local な物理pxを scene-local な物理pxへ変換する。
    ///
    /// overlay は出力全体なので変換不要。layer / 窓装飾は自分の領域外なら
    /// None。窓装飾は client 所有領域 (窓本体) を除外する。
    fn to_local(&self, px: f32, py: f32) -> Option<(f32, f32)> {
        if self.slot == SceneSlot::Overlay {
            return Some((px, py));
        }
        let x = px - self.rect.loc.x as f32;
        let y = py - self.rect.loc.y as f32;
        if x < 0.0 || y < 0.0 || x >= self.rect.size.w as f32 || y >= self.rect.size.h as f32 {
            return None;
        }
        // client が所有する領域は装飾 scene の input 対象から外す。
        if let Some(inner) = self.inner.as_ref() {
            let ix = px - inner.loc.x as f32;
            let iy = py - inner.loc.y as f32;
            if ix >= 0.0 && iy >= 0.0 && ix < inner.size.w as f32 && iy < inner.size.h as f32 {
                return None;
            }
        }
        Some((x, y))
    }
}

/// 出力別 UI scene registry。
#[derive(Default)]
pub(crate) struct UiSceneRegistry {
    scenes: HashMap<SceneKey, UiScene>,
    /// キーボードと IME を受け取る唯一の scene。
    focused: Option<SceneKey>,
    /// 現在 pointer が hovering している scene。
    hovered: Option<SceneKey>,
    /// 新しい scene が使う相対資産の base URI。
    base_url: Option<String>,
    next_id: u64,
    /// scene の作成順 (前面ほど大きい)。
    next_seq: u64,
    /// focused DOM要素の世代。IME transactionのstaleness判定に使う。
    focus_generation: u64,
    /// 出力ごとのテーマ CSS (新規 scene へ引き継ぐ)。
    ///
    /// scene は後から作られるため (layer / 通知)、生成時にテーマ CSS を
    /// 当てないと1フレームだけ既定値で描画されてしまう。
    theme_css_by_output: std::collections::BTreeMap<String, String>,
    /// 出力名が未知の scene 用のテーマ CSS (global)。
    theme_css_fallback: String,
    /// 窓装飾 scene の document が差し替えられた (描画結果が変わる)。
    ///
    /// [`UiSceneRegistry::take_decoration_document_changed`] で観測する。
    decoration_document_changed: bool,
}

impl UiSceneRegistry {
    /// 出力を scene registry へ追加する。同じ output identity は idempotent。
    pub(crate) fn attach(&mut self, output: &Output) -> SceneId {
        self.attach_slot(output, SceneSlot::Overlay)
    }

    /// 出力へ layer scene を追加する。同じ (出力, layer id) は idempotent。
    pub(crate) fn attach_layer(&mut self, output: &Output, layer_id: &str) -> SceneId {
        self.attach_slot(output, SceneSlot::Layer(layer_id.to_string()))
    }

    /// 出力へ窓装飾 scene を追加する。同じ (出力, window id) は idempotent。
    pub(crate) fn attach_decoration(&mut self, output: &Output, window_id: u32) -> SceneId {
        self.attach_slot(output, SceneSlot::Decoration(window_id))
    }

    /// 出力へ通知 scene を追加する。同じ (出力, 通知 id) は idempotent。
    pub(crate) fn attach_notification(
        &mut self,
        output: &Output,
        notification_id: &str,
    ) -> SceneId {
        self.attach_slot(output, SceneSlot::Notification(notification_id.to_string()))
    }

    /// 出力へタイル scene を追加する。同じ (出力, タイル id) は idempotent。
    pub(crate) fn attach_tile(&mut self, output: &Output, tile_id: &str) -> SceneId {
        self.attach_slot(output, SceneSlot::Tile(tile_id.to_string()))
    }

    fn attach_slot(&mut self, output: &Output, slot: SceneSlot) -> SceneId {
        let weak = output.downgrade();
        let key = SceneKey {
            output: weak.clone(),
            slot: slot.clone(),
        };
        if let Some(scene) = self.scenes.get(&key) {
            return scene.id;
        }

        self.next_id = self.next_id.saturating_add(1);
        let id = SceneId(self.next_id);
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let mut engine = BlitzEngine::new();
        engine.set_base_url(self.base_url.clone());
        // 後から作られた scene にもテーマ CSS を引き継ぐ (1フレームだけ
        // 既定値で描画されないようにするため)。
        let theme_css = self
            .theme_css_by_output
            .get(output.name().as_str())
            .cloned()
            .unwrap_or_else(|| self.theme_css_fallback.clone());
        if !theme_css.is_empty() {
            engine.set_theme_css(&theme_css);
        }
        self.scenes.insert(
            key,
            UiScene {
                id,
                output: weak,
                output_name: output.name(),
                slot,
                seq,
                rect: Rectangle::new((0, 0).into(), (0, 0).into()),
                inner: None,
                accepts_input: true,
                engine,
                render: OutputOverlay::default(),
            },
        );
        id
    }

    /// layer scene を破棄する。focus / hover / texture / DOM state も同時に消える。
    pub(crate) fn detach_layer(&mut self, output: &Output, layer_id: &str) -> Option<SceneId> {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Layer(layer_id.to_string()),
        };
        let scene = self.scenes.remove(&key)?;
        if self.focused.as_ref() == Some(&key) {
            self.focused = None;
            self.bump_focus_generation();
        }
        if self.hovered.as_ref() == Some(&key) {
            self.hovered = None;
        }
        Some(scene.id)
    }

    /// 窓装飾 scene を破棄する (指定出力分)。
    pub(crate) fn detach_decoration(&mut self, output: &Output, window_id: u32) -> Option<SceneId> {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Decoration(window_id),
        };
        let scene = self.scenes.remove(&key)?;
        if self.focused.as_ref() == Some(&key) {
            self.focused = None;
            self.bump_focus_generation();
        }
        if self.hovered.as_ref() == Some(&key) {
            self.hovered = None;
        }
        Some(scene.id)
    }

    /// 通知 scene を破棄する (指定出力分)。
    ///
    /// dismiss / TTL 切れで通知を消した时被る。DOM state / texture /
    /// focus / hover も同時に破棄される。
    pub(crate) fn detach_notification(
        &mut self,
        output: &Output,
        notification_id: &str,
    ) -> Option<SceneId> {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Notification(notification_id.to_string()),
        };
        let scene = self.scenes.remove(&key)?;
        if self.focused.as_ref() == Some(&key) {
            self.focused = None;
            self.bump_focus_generation();
        }
        if self.hovered.as_ref() == Some(&key) {
            self.hovered = None;
        }
        Some(scene.id)
    }

    /// タイル scene を破棄する (指定出力分)。
    ///
    /// タイル定義が削除された时被る。DOM state / texture / focus / hover も
    /// 同時に破棄される。
    pub(crate) fn detach_tile(&mut self, output: &Output, tile_id: &str) -> Option<SceneId> {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Tile(tile_id.to_string()),
        };
        let scene = self.scenes.remove(&key)?;
        if self.focused.as_ref() == Some(&key) {
            self.focused = None;
            self.bump_focus_generation();
        }
        if self.hovered.as_ref() == Some(&key) {
            self.hovered = None;
        }
        Some(scene.id)
    }

    /// 窓装飾 scene を全出力から破棄する (窓が閉じた時)。
    ///
    /// 戻り値は破棄された scene の ID 一覧。
    pub(crate) fn detach_window_decorations(&mut self, window_id: u32) -> Vec<SceneId> {
        let stale: Vec<SceneKey> = self
            .scenes
            .keys()
            .filter(|key| key.slot.decoration_window() == Some(window_id))
            .cloned()
            .collect();
        let mut removed = Vec::with_capacity(stale.len());
        for key in stale {
            let Some(scene) = self.scenes.remove(&key) else {
                continue;
            };
            if self.focused.as_ref() == Some(&key) {
                self.focused = None;
                self.bump_focus_generation();
            }
            if self.hovered.as_ref() == Some(&key) {
                self.hovered = None;
            }
            removed.push(scene.id);
        }
        removed
    }

    /// Space上のlive出力と registry を同期する。
    ///
    /// 新規出力には overlay scene を作り、removed/unmapped出力の scene は DOM と
    /// texture ごと破棄する (layer scene も同様)。返り値は破棄された scene の情報。
    pub(crate) fn sync_outputs(&mut self, outputs: &[Output]) -> Vec<DetachResult> {
        let live: HashSet<WeakOutput> = outputs.iter().map(Output::downgrade).collect();
        let stale: Vec<SceneKey> = self
            .scenes
            .keys()
            .filter(|key| !live.contains(&key.output))
            .cloned()
            .collect();
        let mut detached = Vec::with_capacity(stale.len());
        for key in stale {
            if let Some(scene) = self.scenes.remove(&key) {
                let was_focused = self.focused.as_ref() == Some(&key);
                let was_hovered = self.hovered.as_ref() == Some(&key);
                if was_focused {
                    self.focused = None;
                    self.bump_focus_generation();
                }
                if was_hovered {
                    self.hovered = None;
                }
                detached.push(DetachResult {
                    scene_id: scene.id,
                    output_name: scene.output_name.clone(),
                    layer: scene.slot.layer_id().map(str::to_string),
                    decoration: scene.slot.decoration_window(),
                    notification: scene.slot.notification_id().map(str::to_string),
                    tile: scene.slot.tile_id().map(str::to_string),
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
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Overlay,
        };
        let scene = self.scenes.remove(&key)?;
        let was_focused = self.focused.as_ref() == Some(&key);
        let was_hovered = self.hovered.as_ref() == Some(&key);
        if was_focused {
            self.focused = None;
            self.bump_focus_generation();
        }
        if was_hovered {
            self.hovered = None;
        }
        Some(DetachResult {
            scene_id: scene.id,
            output_name: scene.output_name,
            layer: None,
            decoration: None,
            notification: None,
            tile: None,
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

    /// 出力 identity に紐づく overlay scene の key。
    fn overlay_key(output: &Output) -> SceneKey {
        SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Overlay,
        }
    }

    /// 出力 identity に紐づく overlay scene ID。
    pub(crate) fn scene_id(&self, output: &Output) -> Option<SceneId> {
        self.scenes
            .get(&Self::overlay_key(output))
            .map(|scene| scene.id)
    }

    /// overlay scene を読み取り参照する。
    pub(crate) fn scene(&self, output: &Output) -> Option<&UiScene> {
        self.scenes.get(&Self::overlay_key(output))
    }

    /// overlay scene を可変参照する。
    pub(crate) fn scene_mut(&mut self, output: &Output) -> Option<&mut UiScene> {
        self.scenes.get_mut(&Self::overlay_key(output))
    }

    /// 指定出力の layer scene を読み取り参照する。
    #[cfg(test)]
    pub(crate) fn layer_scene(&self, output: &Output, layer_id: &str) -> Option<&UiScene> {
        self.scenes.get(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Layer(layer_id.to_string()),
        })
    }

    /// 指定出力の layer scene を描画順 (古い=背面 → 新しい=前面) で返す。
    pub(crate) fn layer_scenes(&self, output: &Output) -> Vec<(&str, &UiScene)> {
        let weak = output.downgrade();
        let mut layers: Vec<(&str, &UiScene)> = self
            .scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter_map(|(_, scene)| scene.slot.layer_id().map(|id| (id, scene)))
            .collect();
        layers.sort_by_key(|(_, scene)| scene.seq);
        layers
    }

    /// 指定出力の窓装飾 scene 一覧 (window id 順)。
    pub(crate) fn decoration_scenes(&self, output: &Output) -> Vec<(u32, &UiScene)> {
        let weak = output.downgrade();
        let mut scenes: Vec<(u32, &UiScene)> = self
            .scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter_map(|(_, scene)| scene.slot.decoration_window().map(|id| (id, scene)))
            .collect();
        scenes.sort_by_key(|(id, _)| *id);
        scenes
    }

    /// 指定出力の通知 scene 一覧 (作成順)。
    pub(crate) fn notification_scenes(&self, output: &Output) -> Vec<(&str, &UiScene)> {
        let weak = output.downgrade();
        let mut scenes: Vec<(&str, &UiScene)> = self
            .scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter_map(|(_, scene)| scene.slot.notification_id().map(|id| (id, scene)))
            .collect();
        scenes.sort_by_key(|(_, scene)| scene.seq);
        scenes
    }

    /// 指定出力の通知 scene を読み取り参照する。
    #[cfg(test)]
    pub(crate) fn notification_scene(
        &self,
        output: &Output,
        notification_id: &str,
    ) -> Option<&UiScene> {
        self.scenes.get(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Notification(notification_id.to_string()),
        })
    }

    /// 指定出力のタイル scene 一覧 (作成順)。
    pub(crate) fn tile_scenes(&self, output: &Output) -> Vec<(&str, &UiScene)> {
        let weak = output.downgrade();
        let mut scenes: Vec<(&str, &UiScene)> = self
            .scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter_map(|(_, scene)| scene.slot.tile_id().map(|id| (id, scene)))
            .collect();
        scenes.sort_by_key(|(_, scene)| scene.seq);
        scenes
    }

    /// 指定出力のタイル scene を読み取り参照する。
    #[cfg(test)]
    pub(crate) fn tile_scene(&self, output: &Output, tile_id: &str) -> Option<&UiScene> {
        self.scenes.get(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Tile(tile_id.to_string()),
        })
    }

    /// 出力名から一意な live output を返す。
    ///
    /// 同名が複数ある場合は ambiguous として None を返す。
    pub(crate) fn output_by_name(&self, name: &str) -> Option<Output> {
        let mut seen: HashSet<WeakOutput> = HashSet::new();
        let mut matches = self
            .scenes
            .values()
            .filter(|scene| scene.output_name == name)
            .filter(|scene| seen.insert(scene.output.clone()))
            .filter_map(|scene| scene.output.upgrade());
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    /// layer id を持つ scene の出力一覧 (重複排除)。
    ///
    /// global layer は全出力に生成されるため、複数出力が返ることがある。
    /// `Nexus.dom.*` の `layer` 指定は、この出力一覧すべてへ適用する。
    pub(crate) fn outputs_for_layer(&self, layer_id: &str) -> Vec<Output> {
        let mut seen: HashSet<WeakOutput> = HashSet::new();
        let mut outputs: Vec<Output> = self
            .scenes
            .values()
            .filter(|scene| scene.slot.layer_id() == Some(layer_id))
            .filter(|scene| seen.insert(scene.output.clone()))
            .filter_map(|scene| scene.output.upgrade())
            .collect();
        // 出力順は名前に規約化する (focus の対象が安定になるように)。
        outputs.sort_by(|a, b| a.name().as_str().cmp(b.name().as_str()));
        outputs
    }

    /// タイル id を持つ scene の出力一覧 (重複排除)。
    ///
    /// global タイルは全出力に生成されるため、複数出力が返ることがある。
    /// `Nexus.dom.*` の `tile` 指定は、この出力一覧すべてへ適用する。
    pub(crate) fn outputs_for_tile(&self, tile_id: &str) -> Vec<Output> {
        let mut seen: HashSet<WeakOutput> = HashSet::new();
        let mut outputs: Vec<Output> = self
            .scenes
            .values()
            .filter(|scene| scene.slot.tile_id() == Some(tile_id))
            .filter(|scene| seen.insert(scene.output.clone()))
            .filter_map(|scene| scene.output.upgrade())
            .collect();
        // 出力順は名前に規約化する (focus の対象が安定になるように)。
        outputs.sort_by(|a, b| a.name().as_str().cmp(b.name().as_str()));
        outputs
    }

    /// registry内のscene数 (overlay + layer)。
    pub(crate) fn scene_count(&self) -> usize {
        self.scenes.len()
    }

    /// overlay scene が 1 つだけの場合 その出力。
    #[cfg(test)]
    pub(crate) fn only_output(&self) -> Option<Output> {
        let mut overlays = self
            .scenes
            .values()
            .filter(|scene| scene.slot == SceneSlot::Overlay);
        let scene = overlays.next()?;
        if overlays.next().is_some() {
            return None;
        }
        scene.output.upgrade()
    }

    /// 現在の global DOM focus を持つ scene の出力。
    pub(crate) fn focused_output(&self) -> Option<Output> {
        self.focused.as_ref()?.output.upgrade()
    }

    /// 現在の global DOM focus scene ID。
    pub(crate) fn focused_id(&self) -> Option<SceneId> {
        let key = self.focused.as_ref()?;
        self.scenes.get(key).map(|scene| scene.id)
    }

    /// 現在のfocused DOM要素に対応するIME target。
    pub(crate) fn focused_ime_target(&self) -> Option<UiImeTarget> {
        let key = self.focused.as_ref()?;
        let scene = self.scenes.get(key)?;
        if !scene.engine.wants_keyboard() {
            return None;
        }
        Some(UiImeTarget {
            scene_id: scene.id,
            generation: self.focus_generation,
        })
    }

    fn bump_focus_generation(&mut self) {
        self.focus_generation = self.focus_generation.wrapping_add(1);
    }

    /// focused scene が keyboard / IME を受け取るか。
    pub(crate) fn focused_wants_keyboard(&self) -> bool {
        self.focused
            .as_ref()
            .and_then(|key| self.scenes.get(key))
            .map(|scene| scene.engine.wants_keyboard())
            .unwrap_or(false)
    }

    /// focused scene がTab navigationを受け取るか。
    pub(crate) fn focused_wants_tab(&self) -> bool {
        self.focused
            .as_ref()
            .and_then(|key| self.scenes.get(key))
            .map(|scene| scene.engine.wants_tab())
            .unwrap_or(false)
    }

    /// focused scene だけへ key を配送する。
    pub(crate) fn handle_focused_key(&mut self, key: &UiKey) -> bool {
        let Some(scene_key) = self.focused.clone() else {
            return false;
        };
        let Some(scene) = self.scenes.get_mut(&scene_key) else {
            self.focused = None;
            self.bump_focus_generation();
            return false;
        };
        let before = scene.engine.focused_node_id();
        let handled = scene.engine.handle_key(key);
        let after = scene.engine.focused_node_id();
        if handled {
            scene.render.dirty = true;
        }
        self.reconcile_focus_after_key(before, after);
        handled
    }

    /// key処理前後でcanonical focusが変わった場合のglobal focusを同期する。
    fn reconcile_focus_after_key(&mut self, before: Option<NodeId>, after: Option<NodeId>) {
        if before == after {
            return;
        }
        // key操作でcanonical focusが失われたsceneをglobal focusへ残さない。
        if after.is_none() {
            self.focused = None;
        }
        self.bump_focus_generation();
    }

    /// target scene だけへ IME event を配送する。
    ///
    /// focus が移動した後の stale event は focused scene と一致しないため捨てられる。
    pub(crate) fn handle_ime(&mut self, target: UiImeTarget, event: UiImeEvent) -> bool {
        if self.focused_ime_target() != Some(target) {
            return false;
        }
        let Some(scene_key) = self.focused.clone() else {
            return false;
        };
        let Some(scene) = self.scenes.get_mut(&scene_key) else {
            self.focused = None;
            return false;
        };
        scene.engine.handle_ime(event);
        scene.render.dirty = true;
        true
    }

    /// focused scene の IME context。
    pub(crate) fn focused_info(&self) -> Option<FocusedSceneInfo> {
        let key = self.focused.as_ref()?;
        let scene = self.scenes.get(key)?;
        Some(FocusedSceneInfo {
            target: UiImeTarget {
                scene_id: scene.id,
                generation: self.focus_generation,
            },
            caret: scene.engine.caret_rect(),
            surrounding: scene.engine.surrounding_text(),
        })
    }

    /// output-local 座標の要素へ focus を移す。
    ///
    /// z-order (overlay → layer) で最初に見つかった interactive 要素を対象にする。
    /// 別出力/別sceneへ移る場合は旧 scene の DOM focus を必ず解除し、global focus は
    /// 一つのまま維持する。interactive 要素でない場所へのクリックでは、
    /// focused scene の focus も解除する。
    pub(crate) fn focus_at(&mut self, output: &Output, px: f32, py: f32) -> UiSceneFocus {
        let Some(target_key) = self.interactive_scene_at(output, px, py) else {
            return self.clear_focus_at(output);
        };
        let Some(target_scene) = self.scenes.get(&target_key) else {
            return UiSceneFocus::default();
        };
        let target_id = target_scene.id;
        let target_name = target_scene.output_name.clone();
        let mut result = UiSceneFocus::default();

        let (target_events, target_has_focus, target_focus_changed) = {
            let target = self.scenes.get_mut(&target_key).expect("target scene");
            let before = target.engine.focused_node_id();
            let (lx, ly) = target.to_local(px, py).unwrap_or((px, py));
            let events = target.engine.focus_at(lx, ly);
            let has_focus = target.engine.has_focus();
            let focus_changed = before != target.engine.focused_node_id();
            if !events.is_empty() || has_focus {
                target.render.dirty = true;
            }
            (events, has_focus, focus_changed)
        };

        if target_has_focus {
            let mut focus_changed = target_focus_changed;
            if let Some(old_key) = self.focused.clone() {
                if old_key != target_key {
                    focus_changed = true;
                    if let Some(old) = self.scenes.get_mut(&old_key) {
                        if let Some(event) = old.engine.clear_focus_ui() {
                            old.render.dirty = true;
                            result.events.push(UiSceneEvent {
                                output: old.output_name.clone(),
                                scene_id: old.id,
                                event,
                            });
                        }
                    }
                }
            }
            self.focused = Some(target_key);
            if focus_changed {
                self.bump_focus_generation();
            }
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

    /// z-order で最初に見つかった interactive 要素の scene を返す。
    ///
    /// overlay が最前面のため overlay を先に判定し、interactive 要素が無ければ
    /// layer (前面→背面) → タイル (前面→背面) → 窓装飾 (前面→背面) の順に試す。
    fn interactive_scene_at(&self, output: &Output, px: f32, py: f32) -> Option<SceneKey> {
        let overlay_key = Self::overlay_key(output);
        if let Some(scene) = self.scenes.get(&overlay_key) {
            if scene.accepts_input
                && scene
                    .engine
                    .hit(px, py)
                    .map(|hit| hit.interactive)
                    .unwrap_or(false)
            {
                return Some(overlay_key);
            }
        }
        for (id, scene) in self.layer_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Layer(id.to_string()),
                });
            }
        }
        for (id, scene) in self.tile_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Tile(id.to_string()),
                });
            }
        }
        for (window_id, scene) in self.decoration_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Decoration(window_id),
                });
            }
        }
        None
    }

    /// interactive 要素でない場所へのクリック時の focus 解除。
    fn clear_focus_at(&mut self, output: &Output) -> UiSceneFocus {
        let target_key = Self::overlay_key(output);
        let mut result = UiSceneFocus::default();
        let mut focus_changed = false;
        // target自身に古いfocusがあれば解除する。
        if let Some(target) = self.scenes.get_mut(&target_key) {
            if let Some(event) = target.engine.clear_focus_ui() {
                target.render.dirty = true;
                focus_changed = true;
                result.events.push(UiSceneEvent {
                    output: target.output_name.clone(),
                    scene_id: target.id,
                    event,
                });
            }
        }
        // global focus が別 scene ならそちらも解除する。
        if let Some(old_key) = self.focused.take() {
            focus_changed = true;
            if old_key != target_key {
                if let Some(old) = self.scenes.get_mut(&old_key) {
                    if let Some(event) = old.engine.clear_focus_ui() {
                        old.render.dirty = true;
                        result.events.push(UiSceneEvent {
                            output: old.output_name.clone(),
                            scene_id: old.id,
                            event,
                        });
                    }
                }
            }
        }
        if focus_changed {
            self.bump_focus_generation();
        }
        result.wants_keyboard = false;
        result
    }

    /// global DOM focus を解除する。
    pub(crate) fn clear_focus(&mut self) -> Vec<UiSceneEvent> {
        let Some(scene_key) = self.focused.take() else {
            return Vec::new();
        };
        let Some(scene) = self.scenes.get_mut(&scene_key) else {
            return Vec::new();
        };
        let event = scene.engine.clear_focus_ui().map(|event| UiSceneEvent {
            output: scene.output_name.clone(),
            scene_id: scene.id,
            event,
        });
        if event.is_some() {
            scene.render.dirty = true;
        }
        self.bump_focus_generation();
        event.into_iter().collect()
    }

    /// 全 scene の DOM focus を解除する (global source 差し替え時)。
    pub(crate) fn clear_all_focus(&mut self) -> Vec<UiSceneEvent> {
        let had_focus = self.focused.take().is_some();
        if had_focus {
            self.bump_focus_generation();
        }
        let mut events = Vec::new();
        for scene in self.scenes.values_mut() {
            if let Some(event) = scene.engine.clear_focus_ui() {
                scene.render.dirty = true;
                events.push(UiSceneEvent {
                    output: scene.output_name.clone(),
                    scene_id: scene.id,
                    event,
                });
            }
        }
        events
    }

    /// `Nexus.dom.focus()` を overlay / layer / 窓装飾のいずれへ適用する。
    pub(crate) fn dom_focus_target(
        &mut self,
        output: &Output,
        target: SceneTarget<'_>,
        selector: &str,
    ) -> UiSceneDomFocus {
        let target_key = match target {
            SceneTarget::Overlay => Self::overlay_key(output),
            SceneTarget::Layer(id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Layer(id.to_string()),
            },
            SceneTarget::Decoration(window_id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Decoration(window_id),
            },
            SceneTarget::Tile(id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Tile(id.to_string()),
            },
        };
        let changed = {
            let Some(target) = self.scenes.get_mut(&target_key) else {
                return UiSceneDomFocus::default();
            };
            let changed = target.engine.dom_focus(selector);
            if changed {
                target.render.dirty = true;
            }
            changed
        };
        let mut result = UiSceneDomFocus {
            changed,
            ..Default::default()
        };
        if changed {
            if let Some(old_key) = self.focused.clone() {
                if old_key != target_key {
                    if let Some(old) = self.scenes.get_mut(&old_key) {
                        let event = old.engine.clear_focus_ui();
                        // 旧sceneの`:focus`描画はscene-local textureへcacheされる。
                        // focus解除をdirty化しない限り古いstyleが残る。
                        old.render.dirty = true;
                        if let Some(event) = event {
                            result.events.push(UiSceneEvent {
                                output: old.output_name.clone(),
                                scene_id: old.id,
                                event,
                            });
                        }
                    }
                }
            }
            self.focused = Some(target_key);
            self.bump_focus_generation();
        }
        result
    }

    /// output-local 座標の hit test と scene context。
    ///
    /// z-order (overlay → layer → タイル → 窓装飾) で最初に見つかった
    /// interactive 要素を返す。
    pub(crate) fn hit_context(&self, output: &Output, px: f32, py: f32) -> Option<UiSceneHit> {
        let overlay_key = Self::overlay_key(output);
        if let Some(scene) = self.scenes.get(&overlay_key) {
            if scene.accepts_input {
                if let Some(hit) = scene.engine.hit(px, py) {
                    if hit.interactive {
                        return Some(UiSceneHit {
                            output: scene.output_name.clone(),
                            scene_id: scene.id,
                            hit,
                        });
                    }
                }
            }
        }
        for (_id, scene) in self.layer_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            let Some(hit) = scene.engine.hit(lx, ly) else {
                continue;
            };
            if !hit.interactive {
                continue;
            }
            return Some(UiSceneHit {
                output: scene.output_name.clone(),
                scene_id: scene.id,
                hit,
            });
        }
        for (_id, scene) in self.tile_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            let Some(hit) = scene.engine.hit(lx, ly) else {
                continue;
            };
            if !hit.interactive {
                continue;
            }
            return Some(UiSceneHit {
                output: scene.output_name.clone(),
                scene_id: scene.id,
                hit,
            });
        }
        for (_window_id, scene) in self.decoration_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            let Some(hit) = scene.engine.hit(lx, ly) else {
                continue;
            };
            if !hit.interactive {
                continue;
            }
            return Some(UiSceneHit {
                output: scene.output_name.clone(),
                scene_id: scene.id,
                hit,
            });
        }
        None
    }

    /// pointer を target scene へ routing し、hover を更新する。
    ///
    /// 出力境界を越えると旧 scene の hover を解除してから新 scene を更新する。
    /// z-order で最初に見つかった interactive 要素を持つ scene を hover 対象にし、
    /// どれも無ければ overlay scene を hover 対象とする (従来の挙動を維持)。
    pub(crate) fn hover_to(&mut self, output: Option<&Output>, px: f32, py: f32) -> UiSceneHover {
        let target_key = output.and_then(|output| self.hover_target(output, px, py));
        let mut result = UiSceneHover::default();

        if let Some(old_key) = self.hovered.clone() {
            if target_key.as_ref() != Some(&old_key) {
                if let Some(old) = self.scenes.get_mut(&old_key) {
                    let cleared = old.engine.clear_hover_ui();
                    result.changed |= cleared.changed;
                    if cleared.changed {
                        old.render.dirty = true;
                    }
                    for event in cleared.events {
                        result.events.push(UiSceneEvent {
                            output: old.output_name.clone(),
                            scene_id: old.id,
                            event,
                        });
                    }
                }
                self.hovered = None;
            }
        }

        let Some(target_key) = target_key else {
            return result;
        };
        let Some(target) = self.scenes.get_mut(&target_key) else {
            return result;
        };
        let (lx, ly) = target.to_local(px, py).unwrap_or((px, py));
        let hovered = target.engine.hover_to(lx, ly);
        result.changed |= hovered.changed;
        if hovered.changed {
            target.render.dirty = true;
        }
        for event in hovered.events {
            result.events.push(UiSceneEvent {
                output: target.output_name.clone(),
                scene_id: target.id,
                event,
            });
        }
        self.hovered = Some(target_key);
        result
    }

    /// hover 対象 scene を z-order で決める。
    fn hover_target(&self, output: &Output, px: f32, py: f32) -> Option<SceneKey> {
        let overlay_key = Self::overlay_key(output);
        if let Some(scene) = self.scenes.get(&overlay_key) {
            if scene.accepts_input
                && scene
                    .engine
                    .hit(px, py)
                    .map(|hit| hit.interactive)
                    .unwrap_or(false)
            {
                return Some(overlay_key);
            }
        }
        for (id, scene) in self.layer_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Layer(id.to_string()),
                });
            }
        }
        for (id, scene) in self.tile_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Tile(id.to_string()),
                });
            }
        }
        for (window_id, scene) in self.decoration_scenes(output).into_iter().rev() {
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            if scene
                .engine
                .hit(lx, ly)
                .map(|hit| hit.interactive)
                .unwrap_or(false)
            {
                return Some(SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Decoration(window_id),
                });
            }
        }
        // interactive要素が無ければ overlay scene を hover 対象にする。
        self.scenes
            .contains_key(&overlay_key)
            .then_some(overlay_key)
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
        let overlay_key = Self::overlay_key(output);
        if let Some(scene) = self.scenes.get_mut(&overlay_key) {
            if scene.accepts_input {
                let changed = scene.engine.scroll_at(px, py, dx, dy);
                if changed {
                    scene.render.dirty = true;
                }
                if changed {
                    return true;
                }
            }
        }
        for id in self
            .layer_scenes(output)
            .into_iter()
            .rev()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>()
        {
            let key = SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Layer(id),
            };
            let Some(scene) = self.scenes.get_mut(&key) else {
                continue;
            };
            if !scene.accepts_input {
                continue;
            }
            let Some((lx, ly)) = scene.to_local(px, py) else {
                continue;
            };
            let changed = scene.engine.scroll_at(lx, ly, dx, dy);
            if changed {
                scene.render.dirty = true;
                return true;
            }
        }
        false
    }

    /// DOM mutationをsceneへ適用し、focus generationとglobal focusを同期する。
    ///
    /// Blitzのmutationは focused nodeを削除した場合にcanonical focusを解除する。
    /// disabled属性追加ではfocusを保持するため、engine側で明示的に解除する。
    /// どちらの場合もregistryが実際のfocus前後を比較し、古いIME targetを無効化
    /// できるようにする。
    pub(crate) fn apply_dom_mutation(
        &mut self,
        output: &Output,
        mutate: impl FnOnce(&mut BlitzEngine) -> bool,
    ) -> bool {
        self.apply_dom_mutation_at(output, None, mutate)
    }

    /// DOM mutationを overlay / layer scene へ適用する。
    ///
    /// `layer` が `None` のときは overlay scene、`Some(id)` のときは指定した
    /// layer scene を対象にする (timeline は scene 群を横断する)。
    pub(crate) fn apply_dom_mutation_at(
        &mut self,
        output: &Output,
        layer: Option<&str>,
        mutate: impl FnOnce(&mut BlitzEngine) -> bool,
    ) -> bool {
        let target = match layer {
            Some(id) => SceneTarget::Layer(id),
            None => SceneTarget::Overlay,
        };
        self.apply_dom_mutation_target(output, target, mutate)
    }

    /// DOM mutationを対象 scene へ適用する。
    ///
    /// overlay / layer / 窓装飾 / タイルのどれでも同じ pipeline を通す。
    pub(crate) fn apply_dom_mutation_target(
        &mut self,
        output: &Output,
        target: SceneTarget<'_>,
        mutate: impl FnOnce(&mut BlitzEngine) -> bool,
    ) -> bool {
        let key = match target {
            SceneTarget::Overlay => Self::overlay_key(output),
            SceneTarget::Layer(id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Layer(id.to_string()),
            },
            SceneTarget::Decoration(window_id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Decoration(window_id),
            },
            SceneTarget::Tile(id) => SceneKey {
                output: output.downgrade(),
                slot: SceneSlot::Tile(id.to_string()),
            },
        };
        let was_focused = self.focused.as_ref() == Some(&key);
        let (before_focus, after_focus, changed, panicked) = {
            let Some(scene) = self.scenes.get_mut(&key) else {
                return false;
            };
            let before_focus = was_focused
                .then(|| scene.engine.focused_node_id())
                .flatten();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                mutate(&mut scene.engine)
            }));
            let (changed, panicked) = match result {
                Ok(changed) => (changed, false),
                Err(_) => (false, true),
            };
            let after_focus = was_focused
                .then(|| scene.engine.focused_node_id())
                .flatten();
            if changed || panicked {
                scene.render.dirty = true;
            }
            (before_focus, after_focus, changed, panicked)
        };
        if panicked {
            tracing::warn!("ui scene: DOM mutation panicked; scene retained");
        }
        if was_focused {
            match (before_focus, after_focus) {
                (Some(before), Some(after)) if before != after => {
                    self.bump_focus_generation();
                }
                (Some(_), Some(_)) => {}
                (None, Some(_)) => {
                    // registryだけfocusを失っていた場合はcanonical focusを復元する。
                    self.bump_focus_generation();
                }
                (Some(_), None) | (None, None) => {
                    self.focused = None;
                    if before_focus.is_some() {
                        self.bump_focus_generation();
                    }
                }
            }
        }
        changed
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
        let key = Self::overlay_key(output);
        let rect = Rectangle::new((0, 0).into(), (width as i32, height as i32).into());
        self.ensure_scene_document(&key, html, rect, None, scale, true)
    }

    /// layer scene の document を必要時だけ生成・更新する。
    ///
    /// viewport は layer の描画領域 (source physical px)。document が差し替え
    /// られると scene-local DOM state は破棄される。
    pub(crate) fn ensure_layer_document(
        &mut self,
        output: &Output,
        layer_id: &str,
        html: &str,
        rect: Rectangle<i32, Physical>,
        scale: f64,
        accepts_input: bool,
    ) -> bool {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Layer(layer_id.to_string()),
        };
        if !self.scenes.contains_key(&key) {
            self.attach_layer(output, layer_id);
        }
        self.ensure_scene_document(&key, html, rect, None, scale, accepts_input)
    }

    /// 窓装飾 scene の document を必要時だけ生成・更新する。
    ///
    /// viewport は装飾の描画領域 (source physical px)。document が差し替え
    /// られると scene-local DOM state は破棄される。
    ///
    /// `inner` は client が所有する領域 (窓本体)。この領域の pointer は
    /// client へ素通しする。
    ///
    /// document が差し替えられた場合は
    /// [`UiSceneRegistry::take_decoration_document_changed`] で観測できる
    /// (呼び出し側は再描画を要求する)。
    pub(crate) fn ensure_decoration_document(
        &mut self,
        output: &Output,
        window_id: u32,
        spec: &DecorationSceneSpec<'_>,
    ) -> bool {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Decoration(window_id),
        };
        if !self.scenes.contains_key(&key) {
            self.attach_decoration(output, window_id);
        }
        let changed = self.ensure_scene_document(
            &key,
            spec.html,
            spec.rect,
            spec.inner,
            spec.scale,
            spec.accepts_input,
        );
        if changed {
            self.decoration_document_changed = true;
        }
        changed
    }

    /// 通知 scene の document を必要時だけ生成・更新する (E-5)。
    ///
    /// viewport は通知の描画領域 (source physical px)。document が差し替え
    /// られると scene-local DOM state は破棄される。
    ///
    /// 通知は pointer 入力を受け付けない (OSD は背景を奪わない)。
    pub(crate) fn ensure_notification_document(
        &mut self,
        output: &Output,
        notification_id: &str,
        html: &str,
        rect: Rectangle<i32, Physical>,
        scale: f64,
    ) -> bool {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Notification(notification_id.to_string()),
        };
        if !self.scenes.contains_key(&key) {
            self.attach_notification(output, notification_id);
        }
        self.ensure_scene_document(&key, html, rect, None, scale, false)
    }

    /// タイル scene の document を必要時だけ生成・更新する (E-1c)。
    ///
    /// viewport はタイルの描画領域 (source physical px)。document が差し替え
    /// られると scene-local DOM state は破棄される。
    ///
    /// `accepts_input` は spec の `input` フラグ (既定 false)。タイルは
    /// 背景に徹するため、窓のクリックを奪わない。
    pub(crate) fn ensure_tile_document(
        &mut self,
        output: &Output,
        tile_id: &str,
        html: &str,
        rect: Rectangle<i32, Physical>,
        scale: f64,
        accepts_input: bool,
    ) -> bool {
        let key = SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Tile(tile_id.to_string()),
        };
        if !self.scenes.contains_key(&key) {
            self.attach_tile(output, tile_id);
        }
        self.ensure_scene_document(&key, html, rect, None, scale, accepts_input)
    }

    /// 窓装飾 scene の document 差し替えを観測して消費する。
    ///
    /// document が差し替えられると描画結果が変わるため、呼び出し側
    /// (`decoration::sync_decoration_scenes`) は `redraw_dirty` を立てる。
    /// layer scene (`ensure_layer_scenes`) と同じ扱い。
    pub(crate) fn take_decoration_document_changed(&mut self) -> bool {
        std::mem::take(&mut self.decoration_document_changed)
    }

    /// 指定出力の窓装飾 scene のうち、テクスチャの再描画が必要な scene があるか。
    ///
    /// 装飾のテクスチャは scene cache 内の要素として作られるため、内容が
    /// 変わる (document 差し替え / CSSアニメ / DOM更新) ときは scene cache
    /// を再利用しない。そうしないと古いテクスチャのまま残る。
    pub(crate) fn decoration_needs_render(&self, output: &Output) -> bool {
        let weak = output.downgrade();
        self.scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter(|(_, scene)| scene.slot.decoration_window().is_some())
            .any(|(_, scene)| scene.render.dirty || scene.render.animating)
    }

    /// 指定出力のタイル scene のうち、テクスチャの再描画が必要な scene があるか。
    ///
    /// タイルのテクスチャは scene cache 内の要素として作られるため、内容が
    /// 変わる (document 差し替え / CSSアニメ / DOM更新) ときは scene cache
    /// を再利用しない。そうしないと古いテクスチャのまま残る。
    /// 窓装飾 scene (`decoration_needs_render`) と同じ扱い。
    pub(crate) fn tile_needs_render(&self, output: &Output) -> bool {
        let weak = output.downgrade();
        self.scenes
            .iter()
            .filter(|(key, _)| key.output == weak)
            .filter(|(_, scene)| scene.slot.tile_id().is_some())
            .any(|(_, scene)| scene.render.dirty || scene.render.animating)
    }

    fn ensure_scene_document(
        &mut self,
        key: &SceneKey,
        html: &str,
        rect: Rectangle<i32, Physical>,
        inner: Option<Rectangle<i32, Physical>>,
        scale: f64,
        accepts_input: bool,
    ) -> bool {
        let changed = {
            let Some(scene) = self.scenes.get_mut(key) else {
                return false;
            };
            scene.rect = rect;
            scene.inner = inner;
            scene.accepts_input = accepts_input;
            let changed = scene
                .engine
                .ensure_html(
                    html,
                    rect.size.w.max(0) as u32,
                    rect.size.h.max(0) as u32,
                    scale,
                )
                .unwrap_or(false);
            if changed {
                scene.render.dirty = true;
            }
            changed
        };
        if changed {
            if self.focused.as_ref() == Some(key) {
                self.focused = None;
                self.bump_focus_generation();
            }
            if self.hovered.as_ref() == Some(key) {
                self.hovered = None;
            }
        }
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
        let window_count = format!("{window_count} window(s)");
        self.apply_dom_mutation(output, |engine| {
            let mut changed = false;
            changed |= engine.dom_set_text("#nexus-window-count", &window_count);
            changed |= engine.dom_set_text("#nexus-clock", clock);
            changed
        })
    }

    /// output scene が document を持つか。
    pub(crate) fn has_document(&self, output: &Output) -> bool {
        self.scenes
            .get(&Self::overlay_key(output))
            .map(|scene| scene.engine.has_document())
            .unwrap_or(false)
    }

    /// 指定出力のlayer scene が1つでも document を持つか。
    pub(crate) fn has_layer_document(&self, output: &Output) -> bool {
        self.layer_scenes(output)
            .into_iter()
            .any(|(_, scene)| scene.engine.has_document())
    }

    /// 指定出力の窓装飾 scene が1つでも document を持つか。
    pub(crate) fn has_decoration_document(&self, output: &Output) -> bool {
        self.decoration_scenes(output)
            .into_iter()
            .any(|(_, scene)| scene.engine.has_document())
    }

    /// focused scene の document が source / size 変更で失われたか確認する。
    pub(crate) fn reconcile_focus(&mut self) -> bool {
        let Some(key) = self.focused.clone() else {
            return false;
        };
        let valid = self
            .scenes
            .get(&key)
            .map(|scene| scene.engine.has_focus())
            .unwrap_or(false);
        if !valid {
            self.focused = None;
            self.bump_focus_generation();
            if let Some(scene) = self.scenes.get_mut(&key) {
                scene.render.dirty = true;
            }
        }
        !valid
    }

    /// scene-local CSS animationの継続判定を止める。
    ///
    /// overlay無効化中は描画されないため、animation待ちでcompositorがbusyのまま
    /// になるのを防ぐ。
    pub(crate) fn stop_animations(&mut self) {
        for scene in self.scenes.values_mut() {
            scene.render.animating = false;
        }
    }

    /// 全 scene を再描画対象にする。
    pub(crate) fn mark_dirty(&mut self) {
        for scene in self.scenes.values_mut() {
            scene.render.dirty = true;
        }
    }

    /// 指定出力だけを再描画対象にする (overlay + layer)。
    pub(crate) fn mark_dirty_output(&mut self, output: &Output) {
        let weak = output.downgrade();
        for scene in self.scenes.values_mut() {
            if scene.output == weak {
                scene.render.dirty = true;
            }
        }
    }

    /// 指定出力名だけを再描画対象にする (overlay + layer)。
    pub(crate) fn mark_dirty_output_name(&mut self, name: &str) {
        for scene in self.scenes.values_mut() {
            if scene.output_name == name {
                scene.render.dirty = true;
            }
        }
    }

    /// 指定出力に属する scene へテーマ CSS を適用する。
    ///
    /// custom property は document ごとに解決されるため、出力ごとに
    /// 独立した document を持つ scene model が per-output テーマの土台になる。
    /// 戻り値は「どこかの scene でテーマが変化したか」。
    pub(crate) fn set_theme_css_for_output(&mut self, output: &Output, css: &str) -> bool {
        let weak = output.downgrade();
        // 以降に作られる scene へ引き継ぐ。
        self.theme_css_by_output
            .insert(output.name().to_string(), css.to_string());
        let mut changed = false;
        for scene in self.scenes.values_mut() {
            if scene.output != weak {
                continue;
            }
            if scene.engine.set_theme_css(css) {
                scene.render.dirty = true;
                changed = true;
            }
        }
        changed
    }

    /// 指定出力名に属する scene へテーマ CSS を適用する。
    ///
    /// 出力名だけで対象を選ぶため、接続中/切断中を問わない。
    pub(crate) fn set_theme_css_for_output_name(&mut self, output_name: &str, css: &str) -> bool {
        // 以降に作られる scene へ引き継ぐ。
        self.theme_css_by_output
            .insert(output_name.to_string(), css.to_string());
        let mut changed = false;
        for scene in self.scenes.values_mut() {
            if scene.output_name != output_name {
                continue;
            }
            if scene.engine.set_theme_css(css) {
                scene.render.dirty = true;
                changed = true;
            }
        }
        changed
    }

    /// 出力名ごとのテーマ CSS を scene へ適用する。
    ///
    /// scene は自身の出力名に対応する CSS を使う。map に無い出力名の scene は
    /// `fallback` (global テーマ) を使う。global テーマの変更で per-output
    /// テーマを上書きしないための経路。
    pub(crate) fn set_theme_css_by_output(
        &mut self,
        css_by_output: &std::collections::BTreeMap<String, String>,
        fallback: &str,
    ) -> bool {
        // 以降に作られる scene へ引き継ぐ。
        self.theme_css_by_output = css_by_output.clone();
        self.theme_css_fallback = fallback.to_string();
        let mut changed = false;
        for scene in self.scenes.values_mut() {
            let css = css_by_output
                .get(&scene.output_name)
                .map(String::as_str)
                .unwrap_or(fallback);
            if scene.engine.set_theme_css(css) {
                scene.render.dirty = true;
                changed = true;
            }
        }
        changed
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
        self.scenes.remove(&Self::overlay_key(output))
    }

    /// render 後に scene を registry へ戻す。
    pub(crate) fn put_scene(&mut self, scene: UiScene) {
        self.scenes.insert(
            SceneKey {
                output: scene.output.clone(),
                slot: scene.slot.clone(),
            },
            scene,
        );
    }

    /// render 中に registry から layer scene を取り出す。
    pub(crate) fn take_layer_scene(&mut self, output: &Output, layer_id: &str) -> Option<UiScene> {
        self.scenes.remove(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Layer(layer_id.to_string()),
        })
    }

    /// render 後に layer scene を registry へ戻す。
    pub(crate) fn put_layer_scene(&mut self, scene: UiScene) {
        self.scenes.insert(
            SceneKey {
                output: scene.output.clone(),
                slot: scene.slot.clone(),
            },
            scene,
        );
    }

    /// render 中に registry から窓装飾 scene を取り出す。
    pub(crate) fn take_decoration_scene(
        &mut self,
        output: &Output,
        window_id: u32,
    ) -> Option<UiScene> {
        self.scenes.remove(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Decoration(window_id),
        })
    }

    /// render 後に窓装飾 scene を registry へ戻す。
    pub(crate) fn put_decoration_scene(&mut self, scene: UiScene) {
        self.scenes.insert(
            SceneKey {
                output: scene.output.clone(),
                slot: scene.slot.clone(),
            },
            scene,
        );
    }

    /// render 中に registry から通知 scene を取り出す (E-5)。
    pub(crate) fn take_notification_scene(
        &mut self,
        output: &Output,
        notification_id: &str,
    ) -> Option<UiScene> {
        self.scenes.remove(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Notification(notification_id.to_string()),
        })
    }

    /// render 中に registry からタイル scene を取り出す (E-1c)。
    pub(crate) fn take_tile_scene(&mut self, output: &Output, tile_id: &str) -> Option<UiScene> {
        self.scenes.remove(&SceneKey {
            output: output.downgrade(),
            slot: SceneSlot::Tile(tile_id.to_string()),
        })
    }

    /// render 後にタイル scene を registry へ戻す (E-1c)。
    pub(crate) fn put_tile_scene(&mut self, scene: UiScene) {
        self.scenes.insert(
            SceneKey {
                output: scene.output.clone(),
                slot: scene.slot.clone(),
            },
            scene,
        );
    }

    /// render 後に通知 scene を registry へ戻す (E-5)。
    pub(crate) fn put_notification_scene(&mut self, scene: UiScene) {
        self.scenes.insert(
            SceneKey {
                output: scene.output.clone(),
                slot: scene.slot.clone(),
            },
            scene,
        );
    }

    /// 診断用 scene summary。
    pub(crate) fn debug_scenes(&self) -> Vec<UiSceneDebug> {
        let mut scenes: Vec<_> =
            self.scenes
                .values()
                .map(|scene| {
                    let viewport = scene.engine.viewport();
                    UiSceneDebug {
                        output: scene.output_name.clone(),
                        scene_id: scene.id.value(),
                        layer: scene.slot.layer_id().map(str::to_string),
                        decoration: scene.slot.decoration_window(),
                        notification: scene.slot.notification_id().map(str::to_string),
                        tile: scene.slot.tile_id().map(str::to_string),
                        html_hash: scene.render.html_hash,
                        has_texture: scene.render.tex.is_some(),
                        animating: scene.render.animating,
                        frames: scene.render.frame,
                        focused: self.focused.as_ref().is_some_and(|key| {
                            key.output == scene.output && key.slot == scene.slot
                        }),
                        hovered: self.hovered.as_ref().is_some_and(|key| {
                            key.output == scene.output && key.slot == scene.slot
                        }),
                        wants_keyboard: scene.engine.wants_keyboard(),
                        has_document: scene.engine.has_document(),
                        viewport_width: viewport.0,
                        viewport_height: viewport.1,
                        viewport_scale: viewport.2,
                        focused_text_len: scene.engine.focused_text().map(|text| text.len()),
                    }
                })
                .collect();
        scenes.sort_by(|a, b| {
            a.output
                .cmp(&b.output)
                .then_with(|| a.layer.cmp(&b.layer))
                .then_with(|| a.decoration.cmp(&b.decoration))
                .then_with(|| a.notification.cmp(&b.notification))
                .then_with(|| a.tile.cmp(&b.tile))
        });
        scenes
    }

    /// sceneごとの画像資源サマリ (デバッグ用)。
    ///
    /// DOMを走査するため毎フレームのdebug signature計算からは外し、
    /// `/api/state` の応答時だけ呼ぶ。
    pub(crate) fn scene_images(&self) -> Vec<(SceneRef, Vec<UiImageInfo>)> {
        self.scenes
            .values()
            .map(|scene| {
                (
                    scene.slot.scene_ref(&scene.output_name),
                    scene.engine.image_summary(),
                )
            })
            .collect()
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
        assert!(
            scenes
                .dom_focus_target(&b, SceneTarget::Overlay, "#b")
                .changed
        );
        assert!(
            !scenes
                .dom_focus_target(&a, SceneTarget::Overlay, "#b")
                .changed
        );
    }

    /// 出力別のテーマ CSS が、global テーマの変更で上書きされないこと (E-3)。
    ///
    /// global を適用した後も「その出力の有効テーマ」を各 scene へ渡す。
    /// 出力名を scene ごとに独立に持つことで per-output が保持される。
    #[test]
    fn per_output_theme_css_survives_a_global_theme_change() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);

        let per_output = "<style>html{--nexus-accent:#00ff00;}</style>";
        let global = "<style>html{--nexus-accent:#ff0000;}</style>";
        let mut by_output = std::collections::BTreeMap::new();
        by_output.insert("A".to_string(), per_output.to_string());
        by_output.insert("B".to_string(), global.to_string());
        assert!(scenes.set_theme_css_by_output(&by_output, global));
        assert_eq!(scenes.scene_for_test(&a).engine.theme_css(), per_output);
        assert_eq!(scenes.scene_for_test(&b).engine.theme_css(), global);

        // global を差し替えても per-output 側は上書きされない。
        let global2 = "<style>html{--nexus-accent:#0000ff;}</style>";
        let mut by_output2 = std::collections::BTreeMap::new();
        by_output2.insert("A".to_string(), per_output.to_string());
        by_output2.insert("B".to_string(), global2.to_string());
        assert!(scenes.set_theme_css_by_output(&by_output2, global2));
        assert_eq!(scenes.scene_for_test(&a).engine.theme_css(), per_output);
        assert_eq!(scenes.scene_for_test(&b).engine.theme_css(), global2);
    }

    /// 出力名を指定したテーマ適用は、その出力の scene だけを更新する (E-3)。
    #[test]
    fn theme_css_for_output_name_touches_only_that_output() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);

        let css = "<style>html{--nexus-accent:#00ff00;}</style>";
        assert!(scenes.set_theme_css_for_output_name("A", css));
        assert_eq!(scenes.scene_for_test(&a).engine.theme_css(), css);
        assert_eq!(scenes.scene_for_test(&b).engine.theme_css(), "");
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
    fn dom_focus_across_outputs_invalidates_old_scene_texture() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);

        assert!(
            scenes
                .dom_focus_target(&a, SceneTarget::Overlay, "#a")
                .changed
        );
        scenes.scene_mut_for_test(&a).render.dirty = false;
        scenes.scene_mut_for_test(&b).render.dirty = false;

        assert!(
            scenes
                .dom_focus_target(&b, SceneTarget::Overlay, "#b")
                .changed
        );

        assert!(
            scenes.scene_for_test(&a).render.dirty,
            "old scene must redraw without :focus"
        );
        assert!(scenes.scene_for_test(&b).render.dirty);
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
    fn ime_event_is_applied_only_to_its_exact_focused_target() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let target_a = scenes.focused_ime_target().unwrap();

        assert!(scenes.handle_ime(target_a, UiImeEvent::Commit("あ".into())));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("あ")
        );

        scenes.focus_at(&b, 8.0, 8.0);
        let target_b = scenes.focused_ime_target().unwrap();
        assert_ne!(target_a, target_b);
        assert!(!scenes.handle_ime(target_a, UiImeEvent::Commit("x".into())));
        assert_eq!(
            scenes.scene_for_test(&b).engine.focused_text().as_deref(),
            Some("")
        );
        assert!(scenes.handle_ime(target_b, UiImeEvent::Commit("b".into())));
        assert_eq!(
            scenes.scene_for_test(&b).engine.focused_text().as_deref(),
            Some("b")
        );
    }

    #[test]
    fn scale_change_rebuilds_document_before_next_input() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        let html = input_html("a");
        assert!(scenes.ensure_document(&a, &html, 100, 40, 1.0));
        scenes.focus_at(&a, 8.0, 8.0);
        assert!(scenes.handle_focused_key(&key("x")));

        // output-management等によるscale変更を次のinput前に検知すると、
        // 古いCSS座標のdocumentへinputをrouteしない。
        assert!(scenes.ensure_document(&a, &html, 100, 40, 1.5));
        assert_eq!(scenes.scene_for_test(&a).engine.viewport(), (100, 40, 1.5));
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.scene_for_test(&a).engine.focused_text(), None);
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
        let target = scenes.focused_ime_target().unwrap();

        // 時計など既定statusはdocumentを破棄せずin-place更新する。
        assert!(scenes.update_default_status(&a, 2, "12:34"));
        assert!(!scenes.update_default_status(&a, 2, "12:34"));
        assert_eq!(scenes.focused_id(), Some(id));
        assert!(scenes.focused_wants_keyboard());
        assert_eq!(scenes.focused_ime_target(), Some(target));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("x")
        );
        assert!(scenes.handle_ime(target, UiImeEvent::Commit("あ".into())));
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
        let target_a = scenes.focused_ime_target().unwrap();

        // B のdocumentを差し替えてもAのglobal focus/IME targetは残る。
        assert!(scenes.ensure_document(&b, &input_html("b2"), 100, 40, 1.0));
        assert_eq!(scenes.focused_id(), Some(id_a));
        assert!(scenes.focused_wants_keyboard());
        assert_eq!(scenes.focused_ime_target(), Some(target_a));

        // focused A のsource変更はdocumentを破棄し、global focusとIME targetを
        // 解除する。古いexact targetへ届いても再適用してはいけない。
        assert!(scenes.ensure_document(&a, &input_html("a2"), 100, 40, 1.0));
        assert_eq!(scenes.focused_id(), None);
        assert!(!scenes.focused_wants_keyboard());
        assert!(!scenes.handle_ime(target_a, UiImeEvent::Commit("x".into())));
        assert_eq!(scenes.scene_for_test(&a).engine.focused_text(), None);

        // size変更も同じdocument lifecycleとしてfocusを失う。
        scenes.focus_at(&a, 8.0, 8.0);
        let target_a = scenes.focused_ime_target().unwrap();
        assert!(scenes.ensure_document(&a, &input_html("a2"), 120, 40, 1.0));
        assert_eq!(scenes.focused_id(), None);
        assert!(!scenes.handle_ime(target_a, UiImeEvent::Commit("y".into())));
    }

    #[test]
    fn scene_local_changes_invalidate_only_the_affected_texture() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(
            &a,
            r#"<style>body{margin:0}input{font-size:16px;width:80px;height:24px}
                #hover{width:40px;height:40px}
                #scroll{position:absolute;left:50px;top:0px;width:40px;height:20px;overflow:auto}
                #inside{width:40px;height:80px}</style>
                <input id="a" data-nexus="field-a"><div id="hover" data-nexus="hover"></div>
                <div id="scroll"><div id="inside"></div></div>"#,
            100,
            80,
            1.0,
        );
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);
        for output in [&a, &b] {
            scenes.scene_mut_for_test(output).render.dirty = false;
        }

        let hovered = scenes.hover_to(Some(&a), 10.0, 50.0);
        assert!(hovered.changed);
        assert!(scenes.scene_for_test(&a).render.dirty);
        assert!(!scenes.scene_for_test(&b).render.dirty);

        scenes.scene_mut_for_test(&a).render.dirty = false;
        scenes.focus_at(&a, 8.0, 8.0);
        assert!(scenes.scene_for_test(&a).render.dirty);
        assert!(!scenes.scene_for_test(&b).render.dirty);

        scenes.scene_mut_for_test(&a).render.dirty = false;
        assert!(scenes.handle_focused_key(&key("x")));
        assert!(scenes.scene_for_test(&a).render.dirty);

        scenes.scene_mut_for_test(&a).render.dirty = false;
        let target = scenes.focused_ime_target().unwrap();
        assert!(scenes.handle_ime(target, UiImeEvent::Commit("あ".into())));
        assert!(scenes.scene_for_test(&a).render.dirty);
        assert!(!scenes.scene_for_test(&b).render.dirty);

        scenes.scene_mut_for_test(&a).render.dirty = false;
        assert!(scenes.scroll_at(&a, 60.0, 5.0, 0.0, -40.0));
        assert!(scenes.scene_for_test(&a).render.dirty);
        assert!(!scenes.scene_for_test(&b).render.dirty);
    }

    #[test]
    fn focus_generation_changes_within_scene_and_rejects_old_ime_target() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.ensure_document(
            &a,
            r#"<style>body{margin:0}input{font-size:16px;width:80px;height:24px}</style>
                <input id="a" data-nexus="field-a"><input id="b" data-nexus="field-b">"#,
            100,
            60,
            1.0,
        );

        scenes.focus_at(&a, 8.0, 8.0);
        let target_a = scenes.focused_ime_target().unwrap();
        scenes.focus_at(&a, 8.0, 40.0);
        let target_b = scenes.focused_ime_target().unwrap();

        assert_eq!(target_a.scene_id, target_b.scene_id);
        assert_ne!(target_a.generation, target_b.generation);
        assert!(!scenes.handle_ime(target_a, UiImeEvent::Commit("stale".into())));
        assert!(scenes.handle_ime(target_b, UiImeEvent::Commit("new".into())));
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some("new")
        );
    }

    #[test]
    fn clear_and_refocus_creates_new_ime_generation() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);

        scenes.focus_at(&a, 8.0, 8.0);
        let old_target = scenes.focused_ime_target().unwrap();
        scenes.clear_focus();
        assert_eq!(scenes.focused_ime_target(), None);

        scenes.focus_at(&a, 8.0, 8.0);
        let new_target = scenes.focused_ime_target().unwrap();
        assert_eq!(old_target.scene_id, new_target.scene_id);
        assert_ne!(old_target.generation, new_target.generation);
        assert!(!scenes.handle_ime(old_target, UiImeEvent::Commit("stale".into())));
        assert!(scenes.handle_ime(new_target, UiImeEvent::Commit("new".into())));
    }

    #[test]
    fn dom_mutation_removing_focused_input_clears_global_focus_and_ime() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.ensure_document(
            &a,
            r#"<style>body{margin:0}input{font-size:16px;width:80px;height:24px}</style>
                <div id="host"><input id="a" data-nexus="field-a"></div>"#,
            100,
            40,
            1.0,
        );
        scenes.focus_at(&a, 8.0, 8.0);
        let old_target = scenes.focused_ime_target().unwrap();

        assert!(scenes.apply_dom_mutation(&a, |engine| { engine.dom_set_inner_html("#host", "") }));

        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.focused_ime_target(), None);
        assert!(!scenes.handle_ime(old_target, UiImeEvent::Commit("stale".into())));
    }

    #[test]
    fn key_driven_focus_loss_clears_global_focus_and_ime_target() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let old_target = scenes.focused_ime_target().expect("initial target");
        let before = scenes
            .scene_for_test(&a)
            .engine
            .focused_node_id()
            .expect("focused node");

        // key処理内でcanonical focusが失われた場合を再現する。Blitz 0.3 betaの
        // 現行key群にはfocusを除去するkeyが無いため、engine stateを直接消して
        // registryの前後同期だけを検証する。
        scenes.scene_mut_for_test(&a).engine.clear_focus_ui();
        scenes.reconcile_focus_after_key(Some(before), None);
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.focused_ime_target(), None);
        assert!(!scenes.handle_ime(old_target, UiImeEvent::Commit("stale".into())));
    }

    #[test]
    fn focus_transfer_clears_old_scene_composition() {
        let a = output("A");
        let b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.attach(&b);
        scenes.ensure_document(&a, &input_html("a"), 100, 40, 1.0);
        scenes.ensure_document(&b, &input_html("b"), 100, 40, 1.0);
        scenes.focus_at(&a, 8.0, 8.0);
        let target_a = scenes.focused_ime_target().expect("target a");
        assert!(scenes.handle_ime(
            target_a,
            UiImeEvent::Preedit {
                text: "ほ".into(),
                cursor: Some((3, 3)),
            }
        ));

        scenes.focus_at(&b, 8.0, 8.0);
        scenes.focus_at(&a, 8.0, 8.0);
        assert_eq!(
            scenes.scene_for_test(&a).engine.focused_text().as_deref(),
            Some(""),
            "old composition must be cleared before the target changes"
        );
    }

    #[test]
    fn panicking_dom_mutation_retains_scene() {
        let a = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&a);
        scenes.ensure_document(&a, r#"<div id="text">old</div>"#, 100, 40, 1.0);

        assert!(!scenes
            .apply_dom_mutation(&a, |_| -> bool { panic!("intentional DOM mutation panic") }));
        assert_eq!(scenes.scene_count(), 1);
        assert!(scenes.has_document(&a));
        assert!(scenes.apply_dom_mutation(&a, |engine| { engine.dom_set_text("#text", "new") }));
        assert_eq!(
            scenes
                .scene_for_test(&a)
                .engine
                .dom_text("#text")
                .as_deref(),
            Some("new")
        );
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
    fn output_name_lookup_skips_dead_same_name_entries() {
        let dead = output("same");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&dead);
        drop(dead);

        let live = output("same");
        scenes.attach(&live);
        assert_eq!(scenes.output_by_name("same"), Some(live));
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

    /// layer scene の矩形 (transform前のsource physical px)。
    fn top_layer_rect(width: i32, height: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((0, 0).into(), (width, height).into())
    }

    const LAYER_BUTTON: &str = r#"<style>body{margin:0}button{width:40px;height:20px}</style>
           <button id="layer-button" data-nexus="layer-button"></button>"#;

    const TILE_BUTTON: &str = r#"<style>body{margin:0}button{width:40px;height:20px}</style>
           <button id="tile-button" data-nexus="tile-button"></button>"#;

    #[test]
    fn layer_scene_is_separate_from_overlay_scene() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        let overlay_id = scenes.attach(&out);
        let layer_id = scenes.attach_layer(&out, "bar");
        assert_ne!(overlay_id, layer_id);
        // 同じ (出力, layer id) は idempotent。
        assert_eq!(scenes.attach_layer(&out, "bar"), layer_id);
        assert_eq!(scenes.scene_id(&out), Some(overlay_id));

        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            top_layer_rect(200, 40),
            1.0,
            true,
        );
        assert!(scenes.has_layer_document(&out));
        assert_eq!(
            scenes.layer_scene_for_test(&out, "bar").rect.size,
            (200, 40).into()
        );
    }

    #[test]
    fn layer_hit_test_uses_scene_local_origin() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        // layer は出力上端に固定された 200x40 の帯。
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 60).into(), (200, 40).into()),
            1.0,
            true,
        );
        // layer のローカル (10,10) は出力ローカル (10,70)。
        let hit = scenes
            .hit_context(&out, 10.0, 70.0)
            .expect("hit inside layer");
        assert!(hit.hit.interactive);
        assert_eq!(hit.hit.id.as_deref(), Some("layer-button"));
        // layer の領域外は hit しない。
        assert!(scenes.hit_context(&out, 10.0, 10.0).is_none());
    }

    #[test]
    fn overlay_wins_over_layer_in_z_order() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let overlay_html = r#"<style>body{margin:0}button{width:40px;height:20px}</style>
               <button id="overlay-button" data-nexus="overlay-button"></button>"#;
        scenes.ensure_document(&out, overlay_html, 200, 100, 1.0);
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );
        // 同じ位置に overlay と layer の interactive 要素があるなら overlay が勝つ。
        let hit = scenes.hit_context(&out, 10.0, 10.0).expect("hit");
        assert_eq!(hit.hit.id.as_deref(), Some("overlay-button"));
        assert_eq!(hit.scene_id, scenes.scene_id(&out).unwrap());
    }

    #[test]
    fn layer_without_input_does_not_receive_pointer() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            false,
        );
        assert!(scenes.hit_context(&out, 10.0, 10.0).is_none());
        // focus も移動しない。
        let focus = scenes.focus_at(&out, 10.0, 10.0);
        assert!(!focus.wants_keyboard);
        assert_eq!(scenes.focused_id(), None);
    }

    #[test]
    fn layer_and_overlay_share_one_global_focus() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        // overlay の input は画面下部に置き、layer と位置が重ならないようにする。
        let overlay_html = r#"<style>body{margin:0}
            input{font-size:16px;width:80px;height:24px;position:absolute;top:70px;left:0}
            </style><input id="overlay-field" data-nexus="field-overlay">"#;
        scenes.ensure_document(&out, overlay_html, 200, 100, 1.0);
        scenes.ensure_layer_document(
            &out,
            "bar",
            &input_html("layer"),
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );

        // layer 側の input へ focus できる。
        let focus = scenes.focus_at(&out, 8.0, 8.0);
        assert!(focus.wants_keyboard);
        let layer_scene_id = scenes.layer_scene_for_test(&out, "bar").id;
        assert_eq!(scenes.focused_id(), Some(layer_scene_id));
        assert!(scenes.handle_focused_key(&key("l")));
        assert_eq!(
            scenes
                .layer_scene_for_test(&out, "bar")
                .engine
                .focused_text()
                .as_deref(),
            Some("l")
        );
        // IME target も layer scene を指す。
        let target = scenes.focused_ime_target().expect("ime target");
        assert_eq!(target.scene_id, layer_scene_id);

        // overlay 側へ focus を移すと layer の focus は解除される。
        scenes.focus_at(&out, 8.0, 80.0);
        assert_eq!(scenes.focused_id(), scenes.scene_id(&out));
        assert_eq!(
            scenes
                .layer_scene_for_test(&out, "bar")
                .engine
                .focused_text(),
            None
        );
    }

    #[test]
    fn detaching_layer_clears_focus_and_hover() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );
        scenes.focus_at(&out, 10.0, 10.0);
        scenes.hover_to(Some(&out), 10.0, 10.0);
        assert!(scenes.focused_id().is_some());

        assert!(scenes.detach_layer(&out, "bar").is_some());
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.focused_ime_target(), None);
        assert!(!scenes.has_layer_document(&out));
        // 同じ id を再attachすると新しい scene として扱われる。
        let new_id = scenes.attach_layer(&out, "bar");
        assert_ne!(new_id, scenes.scene_id(&out).unwrap());
    }

    #[test]
    fn sync_outputs_removes_layer_scenes_with_the_output() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );
        scenes.focus_at(&out, 10.0, 10.0);
        let layer_scene_id = scenes.layer_scene_for_test(&out, "bar").id;

        let detached = scenes.sync_outputs(&[]);
        assert_eq!(detached.len(), 2);
        assert!(detached.iter().any(|d| d.layer.as_deref() == Some("bar")));
        assert!(detached
            .iter()
            .any(|d| d.layer.as_deref() == Some("bar") && d.scene_id == layer_scene_id));
        assert_eq!(scenes.focused_id(), None);
        assert!(!scenes.has_layer_document(&out));
    }

    #[test]
    fn layer_scenes_are_ordered_back_to_front() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.attach_layer(&out, "back");
        scenes.attach_layer(&out, "front");
        let ids: Vec<&str> = scenes
            .layer_scenes(&out)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec!["back", "front"]);
    }

    #[test]
    fn outputs_for_layer_lists_every_output_that_has_the_layer() {
        // global layer は全出力に生成される。`Nexus.dom.request({layer:...})`
        // はこの出力一覧すべてへ適用する (片方だけ更新されるのを避ける)。
        let out_a = output("A");
        let out_b = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out_a);
        scenes.attach_layer(&out_a, "bar");
        scenes.attach(&out_b);
        scenes.attach_layer(&out_b, "bar");
        // 出力B専用のlayer。
        scenes.attach_layer(&out_b, "dock");

        let mut names: Vec<String> = scenes
            .outputs_for_layer("bar")
            .into_iter()
            .map(|o| o.name().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["A".to_string(), "B".to_string()]);

        let docks: Vec<String> = scenes
            .outputs_for_layer("dock")
            .into_iter()
            .map(|o| o.name().to_string())
            .collect();
        assert_eq!(docks, vec!["B".to_string()]);

        // 存在しないlayer id は空。
        assert!(scenes.outputs_for_layer("nope").is_empty());
    }

    #[test]
    fn dom_mutation_targets_the_layer_scene_not_the_overlay() {
        // `Nexus.dom.request({layer:...})` は layer scene の document へ
        // 適用される。overlay scene へ誤って適用すると selector 不一致で
        // 変更が反映されない。
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_document(
            &out,
            "<div id=\"overlay-only\">OVERLAY</div>",
            200,
            100,
            1.0,
        );
        scenes.attach_layer(&out, "bar");
        scenes.ensure_layer_document(
            &out,
            "bar",
            "<div id=\"bar-state\">0</div>",
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );

        let changed = scenes.apply_dom_mutation_target(&out, SceneTarget::Layer("bar"), |engine| {
            engine.dom_set_text("#bar-state", "7")
        });
        assert!(changed, "layer scene の selector は一致する");

        // 同じ selector を overlay scene へ適用しても一致しない。
        let overlay_changed =
            scenes.apply_dom_mutation_target(&out, SceneTarget::Overlay, |engine| {
                engine.dom_set_text("#bar-state", "8")
            });
        assert!(!overlay_changed, "overlay scene には #bar-state が無い");
    }

    const DECORATION_BUTTON: &str = r#"<style>body{margin:0}button{width:40px;height:20px}</style>
           <button id="decoration-button" data-nexus="decoration-button"></button>"#;

    #[test]
    fn decoration_scene_is_separate_from_overlay_and_layer() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        let overlay_id = scenes.attach(&out);
        let decoration_id = scenes.attach_decoration(&out, 7);
        assert_ne!(overlay_id, decoration_id);
        // 同じ (出力, window id) は idempotent。
        assert_eq!(scenes.attach_decoration(&out, 7), decoration_id);

        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((-6, -6).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: false,
            },
        );
        let ids: Vec<u32> = scenes
            .decoration_scenes(&out)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec![7]);
        assert_eq!(
            scenes.decoration_scene_for_test(&out, 7).rect.size,
            (212, 112).into()
        );
        // layer scene とは別物。
        assert!(scenes.layer_scenes(&out).is_empty());
    }

    #[test]
    fn decoration_scene_hit_test_uses_scene_local_origin() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        // 窓 (100,100)-(200,200) の周囲 6px の装飾。
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((94, 94).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        // scene-local (10,10) は出力ローカル (104,104)。
        let hit = scenes
            .hit_context(&out, 104.0, 104.0)
            .expect("hit inside decoration");
        assert!(hit.hit.interactive);
        assert_eq!(hit.hit.id.as_deref(), Some("decoration-button"));
        // 領域外は hit しない。
        assert!(scenes.hit_context(&out, 10.0, 10.0).is_none());
    }

    #[test]
    fn decoration_input_stops_at_the_client_owned_window_area() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        // 装飾 viewport = (94,94)-(306,206)。client 所有領域 = 窓 (100,100)-(200,200)。
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((94, 94).into(), (212, 112).into()),
                inner: Some(Rectangle::new((100, 100).into(), (100, 100).into())),
                scale: 1.0,
                accepts_input: true,
            },
        );
        // 枠 (inset) 領域は decoration が受け取る。
        let hit = scenes
            .hit_context(&out, 96.0, 96.0)
            .expect("hit in the inset area");
        assert_eq!(hit.hit.id.as_deref(), Some("decoration-button"));
        // 窓本体は client 所有 → decoration は hit しない。
        assert!(scenes.hit_context(&out, 150.0, 150.0).is_none());
        // 枠の内外どちらでも client 側の矩形は占有しない。
        assert!(scenes.hit_context(&out, 400.0, 400.0).is_none());
    }

    #[test]
    fn decoration_without_input_does_not_receive_pointer() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: false,
            },
        );
        assert!(scenes.hit_context(&out, 10.0, 10.0).is_none());
        let focus = scenes.focus_at(&out, 10.0, 10.0);
        assert!(!focus.wants_keyboard);
        assert_eq!(scenes.focused_id(), None);
    }

    #[test]
    fn layer_wins_over_decoration_in_z_order() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_layer_document(
            &out,
            "bar",
            LAYER_BUTTON,
            Rectangle::new((0, 0).into(), (200, 40).into()),
            1.0,
            true,
        );
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        let hit = scenes.hit_context(&out, 10.0, 10.0).expect("hit");
        assert_eq!(hit.hit.id.as_deref(), Some("layer-button"));
    }

    #[test]
    fn dom_mutation_targets_the_decoration_scene() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        let changed =
            scenes.apply_dom_mutation_target(&out, SceneTarget::Decoration(7), |engine| {
                engine.dom_set_text("#decoration-button", "hi")
            });
        assert!(changed);
        // 対象 scene の DOM が更新されている。
        let scene = scenes.decoration_scene_for_test(&out, 7);
        assert_eq!(
            scene.engine.dom_text("#decoration-button"),
            Some("hi".into())
        );
        // overlay scene には影響しない。
        let overlay = scenes.scene_for_test(&out);
        assert_eq!(overlay.engine.dom_text("#decoration-button"), None);
    }

    #[test]
    fn dom_focus_targets_the_decoration_scene() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        let result =
            scenes.dom_focus_target(&out, SceneTarget::Decoration(7), "#decoration-button");
        assert!(result.changed);
        assert!(scenes.focused_id().is_some());
        // global focus は装飾 scene が保持する。
        assert!(scenes
            .decoration_scene_for_test(&out, 7)
            .engine
            .focused_node_id()
            .is_some());
        // overlay scene の focus は取らない。
        assert_eq!(scenes.scene_for_test(&out).engine.focused_node_id(), None);
    }

    #[test]
    fn dom_mutation_for_a_missing_decoration_scene_is_a_noop() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let changed =
            scenes.apply_dom_mutation_target(&out, SceneTarget::Decoration(99), |engine| {
                engine.dom_set_text("#decoration-button", "hi")
            });
        assert!(!changed);
        assert!(scenes.decoration_scenes(&out).is_empty());
    }

    #[test]
    fn detaching_window_decorations_clears_scene_and_focus() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        scenes.focus_at(&out, 10.0, 10.0);
        scenes.hover_to(Some(&out), 10.0, 10.0);
        assert!(scenes.focused_id().is_some());

        let removed = scenes.detach_window_decorations(7);
        assert_eq!(removed.len(), 1);
        assert_eq!(scenes.focused_id(), None);
        assert_eq!(scenes.focused_ime_target(), None);
        assert!(scenes.decoration_scenes(&out).is_empty());
        // 他の窓の装飾は残る。
        scenes.ensure_decoration_document(
            &out,
            8,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        assert_eq!(scenes.detach_window_decorations(7).len(), 0);
        assert_eq!(scenes.decoration_scenes(&out).len(), 1);
    }

    #[test]
    fn notification_scenes_are_independent_per_output_and_notification() {
        // 通知1件 = 出力ごとに1つの scene。通知 id が違えば別 scene。
        let out = output("A");
        let other = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.attach(&other);
        let rect = Rectangle::new((424, 520).into(), (360, 64).into());
        let html = "<style>body{margin:0}</style><div class=\"toast\"></div>";

        assert!(scenes.ensure_notification_document(&out, "n1", html, rect, 1.0));
        assert!(scenes.ensure_notification_document(&out, "n2", html, rect, 1.0));
        assert!(scenes.ensure_notification_document(&other, "n1", html, rect, 1.0));
        assert_eq!(scenes.notification_scenes(&out).len(), 2);
        assert_eq!(scenes.notification_scenes(&other).len(), 1);
        assert!(scenes.notification_scene(&out, "n1").is_some());

        // 通知は入力を受け付けない (OSD は背景を奪わない)。
        let scene = scenes.notification_scene(&out, "n1").expect("scene");
        assert!(!scene.accepts_input);

        // 破棄すると registry から消える (dismiss の回帰)。
        assert!(scenes.detach_notification(&out, "n1").is_some());
        assert_eq!(scenes.notification_scenes(&out).len(), 1);
        assert!(scenes.notification_scene(&out, "n1").is_none());
        // 同じ通知 id でも別出力の scene は残る。
        assert_eq!(scenes.notification_scenes(&other).len(), 1);
    }

    #[test]
    fn sync_outputs_removes_notification_scenes_with_the_output() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let rect = Rectangle::new((424, 520).into(), (360, 64).into());
        let html = "<style>body{margin:0}</style><div class=\"toast\"></div>";
        scenes.ensure_notification_document(&out, "n1", html, rect, 1.0);
        let scene_id = scenes.notification_scene(&out, "n1").expect("scene").id;

        let detached = scenes.sync_outputs(&[]);
        assert!(detached
            .iter()
            .any(|d| d.notification.as_deref() == Some("n1") && d.scene_id == scene_id));
        assert!(scenes.notification_scenes(&out).is_empty());
    }

    #[test]
    fn tile_scenes_are_independent_per_output_and_tile() {
        // タイル1つ = 出力ごとに1つの scene。タイル id が違えば別 scene。
        let out = output("A");
        let other = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.attach(&other);
        let rect = Rectangle::new((20, 30).into(), (120, 80).into());
        let html = "<style>body{margin:0}</style><div class=\"badge\"></div>";

        assert!(scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false));
        assert!(scenes.ensure_tile_document(&out, "tile:1", html, rect, 1.0, false));
        assert!(scenes.ensure_tile_document(&other, "tile:0", html, rect, 1.0, false));
        assert_eq!(scenes.tile_scenes(&out).len(), 2);
        assert_eq!(scenes.tile_scenes(&other).len(), 1);
        assert!(scenes.tile_scene(&out, "tile:0").is_some());

        // 既定 (input=false) のタイルは入力を受け付けない (窓のクリックを奪わない)。
        let scene = scenes.tile_scene(&out, "tile:0").expect("scene");
        assert!(!scene.accepts_input);

        // 破棄すると registry から消える (タイル削除の回帰)。
        assert!(scenes.detach_tile(&out, "tile:0").is_some());
        assert_eq!(scenes.tile_scenes(&out).len(), 1);
        assert!(scenes.tile_scene(&out, "tile:0").is_none());
        // 同じタイル id でも別出力の scene は残る。
        assert_eq!(scenes.tile_scenes(&other).len(), 1);
    }

    #[test]
    fn tile_scene_without_input_does_not_receive_pointer() {
        // タイル (input=false) は背景として通り、窓のクリックを奪わない。
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let rect = Rectangle::new((0, 0).into(), (200, 120).into());
        scenes.ensure_tile_document(&out, "tile:0", TILE_BUTTON, rect, 1.0, false);
        assert!(scenes.hit_context(&out, 10.0, 10.0).is_none());
    }

    #[test]
    fn tile_scene_with_input_receives_pointer_before_decoration() {
        // input=true のタイルは decorator より手前 (z-order: layer → tile → decoration)。
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let rect = Rectangle::new((0, 0).into(), (200, 120).into());
        scenes.ensure_tile_document(&out, "tile:0", TILE_BUTTON, rect, 1.0, true);
        let hit = scenes.hit_context(&out, 10.0, 10.0).expect("hit");
        assert!(hit.hit.interactive);
        assert_eq!(hit.hit.id.as_deref(), Some("tile-button"));
    }

    #[test]
    fn outputs_for_tile_lists_every_output_that_has_the_tile() {
        let out = output("A");
        let other = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.attach(&other);
        let rect = Rectangle::new((0, 0).into(), (200, 120).into());
        let html = "<style>body{margin:0}</style><div></div>";
        scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false);
        scenes.ensure_tile_document(&other, "tile:0", html, rect, 1.0, false);
        scenes.ensure_tile_document(&other, "tile:1", html, rect, 1.0, false);

        let outputs = scenes.outputs_for_tile("tile:0");
        assert_eq!(outputs.len(), 2);
        assert!(scenes.outputs_for_tile("tile:1").len() == 1);
        assert!(scenes.outputs_for_tile("nope").is_empty());
    }

    #[test]
    fn sync_outputs_removes_tile_scenes_with_the_output() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let rect = Rectangle::new((0, 0).into(), (200, 120).into());
        let html = "<style>body{margin:0}</style><div></div>";
        scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false);
        let scene_id = scenes.tile_scene(&out, "tile:0").expect("scene").id;

        let detached = scenes.sync_outputs(&[]);
        assert!(detached
            .iter()
            .any(|d| d.tile.as_deref() == Some("tile:0") && d.scene_id == scene_id));
        assert!(scenes.tile_scenes(&out).is_empty());
    }

    #[test]
    fn sync_outputs_removes_decoration_scenes_with_the_output() {
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        let decoration_scene_id = scenes.decoration_scene_for_test(&out, 7).id;

        let detached = scenes.sync_outputs(&[]);
        assert_eq!(detached.len(), 2);
        assert!(detached
            .iter()
            .any(|d| d.decoration == Some(7) && d.scene_id == decoration_scene_id));
        assert!(scenes.decoration_scenes(&out).is_empty());
    }

    #[test]
    fn decoration_document_change_is_reported_once_for_redraw() {
        // 装飾 document の差し替えは描画結果が変わるため、呼び出し側
        // (`decoration::sync_decoration_scenes`) が redraw を要求する。
        // フラグは消費式 (1回だけ true を返す)。
        let out = output("A");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        let spec = DecorationSceneSpec {
            html: DECORATION_BUTTON,
            rect: Rectangle::new((0, 0).into(), (212, 112).into()),
            inner: None,
            scale: 1.0,
            accepts_input: true,
        };
        assert!(scenes.ensure_decoration_document(&out, 7, &spec));
        assert!(scenes.take_decoration_document_changed());
        // 消費済みなので次は false。
        assert!(!scenes.take_decoration_document_changed());

        // 同じHTML・同じviewport なら document は差し替わらない。
        assert!(!scenes.ensure_decoration_document(&out, 7, &spec));
        assert!(!scenes.take_decoration_document_changed());

        // HTML が変われば document が差し替わる。
        let changed_html = DecorationSceneSpec {
            html: "<style>body{margin:0}</style><div class=\"frame\"></div>",
            ..spec
        };
        assert!(scenes.ensure_decoration_document(&out, 7, &changed_html));
        assert!(scenes.take_decoration_document_changed());

        // viewport (窓サイズ) が変われば document が差し替わる。
        let resized = DecorationSceneSpec {
            rect: Rectangle::new((0, 0).into(), (320, 200).into()),
            ..changed_html
        };
        assert!(scenes.ensure_decoration_document(&out, 7, &resized));
        assert!(scenes.take_decoration_document_changed());
    }

    #[test]
    fn decoration_scene_reports_when_its_texture_needs_a_rerender() {
        // 装飾テクスチャは scene cache 内の要素として作られる。内容が
        // 変わっている間だけ「再描画が必要」と報告して、cache再利用を
        // 止める。そうしないと古いテクスチャのまま残る。
        let out = output("A");
        let other = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.ensure_decoration_document(
            &out,
            7,
            &DecorationSceneSpec {
                html: DECORATION_BUTTON,
                rect: Rectangle::new((0, 0).into(), (212, 112).into()),
                inner: None,
                scale: 1.0,
                accepts_input: true,
            },
        );
        // document 生成直後は dirty (テクスチャ未作成)。
        assert!(scenes.decoration_needs_render(&out));
        // テクスチャが焼いて dirty が落ちたら再描画不要。
        scenes.decoration_scene_mut_for_test(&out, 7).render.dirty = false;
        assert!(!scenes.decoration_needs_render(&out));
        // 別出力の装飾は影響しない。
        assert!(!scenes.decoration_needs_render(&other));
        // CSSアニメ中は animating が立ったままになる。
        scenes
            .decoration_scene_mut_for_test(&out, 7)
            .render
            .animating = true;
        assert!(scenes.decoration_needs_render(&out));
    }

    #[test]
    fn tile_needs_render_tracks_the_tile_texture_state() {
        // タイルのテクスチャは scene cache 内の要素として作られるため、
        // dirty / animating の間は cache を再利用しない (古いテクスチャ防止)。
        let out = output("A");
        let other = output("B");
        let mut scenes = UiSceneRegistry::default();
        scenes.attach(&out);
        scenes.attach(&other);
        let rect = Rectangle::new((0, 0).into(), (200, 120).into());
        let html = "<style>body{margin:0}</style><div></div>";
        scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false);
        // document 生成直後は dirty (テクスチャ未作成)。
        assert!(scenes.tile_needs_render(&out));
        // テクスチャが焼いて dirty が落ちたら再描画不要。
        scenes.tile_scene_mut_for_test(&out, "tile:0").render.dirty = false;
        assert!(!scenes.tile_needs_render(&out));
        // 別出力のタイルは影響しない。
        assert!(!scenes.tile_needs_render(&other));
        // CSSアニメ中は animating が立ったままになる。
        scenes
            .tile_scene_mut_for_test(&out, "tile:0")
            .render
            .animating = true;
        assert!(scenes.tile_needs_render(&out));
    }

    impl UiSceneRegistry {
        fn scene_for_test(&self, output: &Output) -> &UiScene {
            self.scene(output).expect("scene")
        }

        fn scene_mut_for_test(&mut self, output: &Output) -> &mut UiScene {
            self.scene_mut(output).expect("scene")
        }

        fn layer_scene_for_test(&self, output: &Output, layer_id: &str) -> &UiScene {
            self.layer_scene(output, layer_id).expect("layer scene")
        }

        fn decoration_scene_for_test(&self, output: &Output, window_id: u32) -> &UiScene {
            self.scenes
                .get(&SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Decoration(window_id),
                })
                .expect("decoration scene")
        }

        fn decoration_scene_mut_for_test(
            &mut self,
            output: &Output,
            window_id: u32,
        ) -> &mut UiScene {
            self.scenes
                .get_mut(&SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Decoration(window_id),
                })
                .expect("decoration scene")
        }

        fn tile_scene_mut_for_test(&mut self, output: &Output, tile_id: &str) -> &mut UiScene {
            self.scenes
                .get_mut(&SceneKey {
                    output: output.downgrade(),
                    slot: SceneSlot::Tile(tile_id.to_string()),
                })
                .expect("tile scene")
        }
    }
}
