//! `/ui/` 配下のファイルのみ許可するローカルリソースローダ。
//!
//! Blitz の `NetProvider` に差し込み、`file:` スキームのうち探索ルート
//! (アクティブテンプレートの `ui/`、`_shared/` 等) 配下だけを読む。
//! `http(s)` 等の外部リソースは既定で拒否する (空バイトで完了させ、
//! 描画が pending のまま止まるのを防ぐ)。
//!
//! 読み込んだバイトは **プロセス共有の LRU キャッシュ** に保持する。
//!
//! - 1ファイル上限: [`MAX_ASSET_BYTES`]
//! - キャッシュ総量上限: [`MAX_CACHE_BYTES`] / エントリ数上限: [`MAX_CACHE_ENTRIES`]
//! - decode 後の想定ピクセル数上限: [`MAX_ASSET_PIXELS`]
//!   (ヘッダ寸法だけを先に読み、decompression bomb を防ぐ)
//!
//! decode 自体は Blitz の document 側 (scene-local cache) が行う。
//! つまり「読み込みバイト」はプロセス共有、「decode済み画像」は scene-local。
//!
//! キャッシュの統計は `/api/state` の `assetCache` から観測できる。

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};

/// 1ファイルあたりの最大バイト数 (8 MiB)。
pub(crate) const MAX_ASSET_BYTES: u64 = 8 * 1024 * 1024;
/// decode 後の想定ピクセル数の上限 (4096x4096 = 16 Mpx)。
pub(crate) const MAX_ASSET_PIXELS: u64 = 16 * 1024 * 1024;
/// プロセス共有キャッシュの総バイト上限 (32 MiB)。
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// プロセス共有キャッシュのエントリ数上限。
const MAX_CACHE_ENTRIES: usize = 128;

/// ファイルの変更検出用スタンプ (サイズ + mtime)。
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    mtime: Option<SystemTime>,
}

#[derive(Clone)]
struct CacheEntry {
    bytes: Bytes,
    stamp: FileStamp,
}

/// プロセス共有のアセット LRU キャッシュ。
struct AssetCache {
    entries: HashMap<PathBuf, CacheEntry>,
    /// LRU 順序 (先頭が最古)。
    order: VecDeque<PathBuf>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
    rejected_large: u64,
    rejected_pixels: u64,
}

impl AssetCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_bytes,
            max_entries,
            hits: 0,
            misses: 0,
            evictions: 0,
            rejected_large: 0,
            rejected_pixels: 0,
        }
    }

    /// キャッシュから取得する。
    ///
    /// ファイルのスタンプ (サイズ/mtime) が変わっているものは stale とみなして
    /// 破棄し、miss として扱う (開発中の差し替えが反映される)。
    fn get(&mut self, path: &Path, stamp: FileStamp) -> Option<Bytes> {
        let Some(entry) = self.entries.get(path) else {
            self.misses += 1;
            return None;
        };
        if entry.stamp != stamp {
            self.remove(path);
            self.misses += 1;
            return None;
        }
        // LRU 更新: 使用したエントリを最新 (末尾) へ移す。
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
        }
        self.order.push_back(path.to_path_buf());
        self.hits += 1;
        Some(entry.bytes.clone())
    }

    fn insert(&mut self, path: PathBuf, bytes: Bytes, stamp: FileStamp) {
        if let Some(old) = self.entries.remove(&path) {
            self.total_bytes -= old.bytes.len();
            if let Some(pos) = self.order.iter().position(|p| *p == path) {
                self.order.remove(pos);
            }
        }
        self.total_bytes += bytes.len();
        self.entries
            .insert(path.clone(), CacheEntry { bytes, stamp });
        self.order.push_back(path);
        self.evict();
    }

    /// 総量/エントリ数の上限を超えたら最古から捨てる。
    fn evict(&mut self) {
        while self.total_bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.total_bytes -= entry.bytes.len();
            }
            self.evictions += 1;
        }
    }

    fn remove(&mut self, path: &Path) {
        if let Some(entry) = self.entries.remove(path) {
            self.total_bytes -= entry.bytes.len();
        }
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
        }
    }

    fn stats(&self) -> AssetCacheStats {
        AssetCacheStats {
            entries: self.entries.len(),
            bytes: self.total_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            rejected_large: self.rejected_large,
            rejected_pixels: self.rejected_pixels,
            max_bytes: self.max_bytes,
            max_entries: self.max_entries,
            max_file_bytes: MAX_ASSET_BYTES,
            max_pixels: MAX_ASSET_PIXELS,
        }
    }
}

/// `/api/state` へ公開するアセットキャッシュの統計。
#[derive(Debug, Clone, Copy)]
pub(crate) struct AssetCacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    /// サイズ上限で拒否したファイル数。
    pub rejected_large: u64,
    /// ピクセル上限で拒否したファイル数。
    pub rejected_pixels: u64,
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_pixels: u64,
}

/// プロセス共有キャッシュ (ffi不要のRust側global)。
fn global_cache() -> &'static Mutex<AssetCache> {
    static CACHE: OnceLock<Mutex<AssetCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AssetCache::new(MAX_CACHE_BYTES, MAX_CACHE_ENTRIES)))
}

/// キャッシュ操作のロック。poison 時はQuietに回復する (compositor は落とさない)。
fn with_cache<R>(f: impl FnOnce(&mut AssetCache) -> R) -> R {
    let mut guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// アセットキャッシュの統計 (デバッグ用)。
pub(crate) fn cache_stats() -> AssetCacheStats {
    with_cache(|cache| cache.stats())
}

/// 読み込みに失敗したアセットURLの記録。
///
/// Blitz は `background-image` / `mask-image` の読み込み失敗を要素へ
/// 伝播しない (status が `Loading` のまま残る) ため、観測側で
/// 「壊れた画像」を判定するにはローダー側の記録が必要になる。
/// `<img>` も要素の画像データが無しのままなので、読み込み中の要素と
/// 失敗した要素を区別するには similarly 記録が要る。
#[derive(Clone, Default)]
pub(crate) struct FailedAssets {
    inner: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl FailedAssets {
    pub(crate) fn record(&self, url: &str) {
        if let Ok(mut set) = self.inner.lock() {
            set.insert(url.to_string());
        }
    }

    pub(crate) fn contains(&self, url: &str) -> bool {
        self.inner
            .lock()
            .map(|set| set.contains(url))
            .unwrap_or(false)
    }

    /// 記録を消す (document を作り直すとき、古い失敗を引き継がない)。
    pub(crate) fn clear(&self) {
        if let Ok(mut set) = self.inner.lock() {
            set.clear();
        }
    }
}

/// 失敗したURLを複数の表記で記録する。
///
/// `<img src>` の属性値は生の文字列 (`foo.png`) だが、fetch 側は解決済みURL
/// (`file:///ui/foo.png`) を持つ。観測側が両者を突き合わせられるよう、
/// 失敗URLは「相対表記」(`/ui/foo.png` と `foo.png`) でも記録する。
fn failure_keys(url: &Url) -> Vec<String> {
    let mut keys = vec![url.to_string()];
    let text = url.as_str();
    if let Some(rest) = text.strip_prefix("file:///ui/") {
        keys.push(format!("/ui/{rest}"));
        keys.push(rest.to_string());
    } else if let Some(abs) = text.strip_prefix("file://") {
        keys.push(abs.to_string());
        // 絶対パス (base URL がテンプレートの index.html の場合) では
        // ファイル名でも引けるようにする。
        if let Some(base) = abs.rsplit('/').next().filter(|s| !s.is_empty()) {
            keys.push(base.to_string());
        }
    }
    keys
}

pub(crate) struct LocalNet {
    roots: Vec<PathBuf>,
    failures: FailedAssets,
}

impl LocalNet {
    /// 探索ルートだけで provider を作る (失敗記録は内部で持つ)。
    #[cfg(test)]
    pub(crate) fn new(roots: Vec<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            roots,
            failures: FailedAssets::default(),
        })
    }

    /// 失敗記録を引き継いで provider を作る (scene 側で共有する)。
    pub(crate) fn with_failures(roots: Vec<PathBuf>, failures: FailedAssets) -> Arc<Self> {
        Arc::new(Self { roots, failures })
    }

    fn load(&self, url: &Url) -> Option<Bytes> {
        if url.scheme() != "file" {
            return None;
        }
        let path = url.to_file_path().ok()?;
        self.load_path(&path)
    }

    /// 探索ルート配下のファイルを読み出す。ルート外は `None`。
    fn load_path(&self, path: &Path) -> Option<Bytes> {
        let canonical = self.resolve_path(path)?;
        read_asset(&canonical)
    }

    /// 探索ルート配下の実ファイルへ解決する (canonical path)。
    ///
    /// ここで canonicalize してルート内か判定してからキャッシュを引く。
    /// (キャッシュだけ先に引くと、別テンプレートの探索ルート外ファイルを
    ///  共有キャッシュ経由で読めてしまう)
    fn resolve_path(&self, path: &Path) -> Option<PathBuf> {
        // `/ui/<rel>` を探索ルートから解決する。
        if let Ok(rel) = path.strip_prefix("/ui") {
            for root in &self.roots {
                if let Some(full) = safe_under(root, rel) {
                    return Some(full);
                }
            }
            return None;
        }
        // 探索ルート配下の実ファイル (テンプレートの相対資産など)。
        // ルートと候補を canonicalize してから比較する。
        // 字面 `starts_with` のままだと、ルート内のシンボリックリンクで
        // 根の外 (他ユーザーのファイル等) へ脱出できてしまう。
        for root in &self.roots {
            let (Ok(canon_root), Ok(canon_path)) = (root.canonicalize(), path.canonicalize())
            else {
                continue;
            };
            if canon_path.starts_with(&canon_root) {
                return Some(canon_path);
            }
        }
        None
    }
}

impl NetProvider for LocalNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.clone();
        let data = self.load(&url);
        if data.is_none() {
            // 読み込み失敗を記録する。Blitz は background/mask 画像の失敗を
            // 要素へ伝播しないので、観測側 (`image_summary`) が使う。
            for key in failure_keys(&url) {
                self.failures.record(&key);
            }
        }
        // 失敗時も空バイトで完了させ、描画が pending で止まるのを防ぐ。
        handler.bytes(url.to_string(), data.unwrap_or_default());
    }
}

/// canonical path のファイルを読む (サイズ/ピクセル予算つき, LRU キャッシュ経由)。
fn read_asset(path: &Path) -> Option<Bytes> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let stamp = FileStamp {
        len: meta.len(),
        mtime: meta.modified().ok(),
    };
    if stamp.len > MAX_ASSET_BYTES {
        with_cache(|cache| cache.rejected_large += 1);
        return None;
    }
    if let Some(bytes) = with_cache(|cache| cache.get(path, stamp)) {
        return Some(bytes);
    }
    let data = std::fs::read(path).ok()?;
    // decode 後のメモリ量が爆発しないよう、ヘッダ寸法で先に弾く。
    if let Some((width, height)) = image_dimensions(&data) {
        if (width as u64).saturating_mul(height as u64) > MAX_ASSET_PIXELS {
            with_cache(|cache| cache.rejected_pixels += 1);
            return None;
        }
    }
    let bytes = Bytes::from(data);
    with_cache(|cache| cache.insert(path.to_path_buf(), bytes.clone(), stamp));
    Some(bytes)
}

/// `rel` を `root` 配下に安全に解決する (`..` とシンボリック脱出を拒否)。
fn safe_under(root: &Path, rel: &Path) -> Option<PathBuf> {
    if rel.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    let base = root.canonicalize().ok()?;
    let candidate = base.join(rel).canonicalize().ok()?;
    (candidate.starts_with(&base) && candidate.is_file()).then_some(candidate)
}

// ---------------------------------------------------------------------------
// 画像ヘッダの寸法判定 (decode せずにピクセル予算を適用するため)
// ---------------------------------------------------------------------------

/// 画像のピクセル寸法を読む。判定できない形式は `None`。
fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    png_dimensions(bytes)
        .or_else(|| gif_dimensions(bytes))
        .or_else(|| jpeg_dimensions(bytes))
        .or_else(|| webp_dimensions(bytes))
        .or_else(|| svg_dimensions(bytes))
}

/// PNG: IHDR チャンクに寸法がある。
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(MAGIC) || bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((width, height))
}

/// GIF: ヘッダ直後に寸法がある (LSB first)。
fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a") {
        return None;
    }
    if bytes.len() < 10 {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    Some((width, height))
}

/// JPEG: SOF (Start Of Frame) マーカーに寸法がある。
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        // 単独マーカー (長さフィールドなし)。
        if marker == 0x01 || marker == 0xD8 || (0xD0..=0xD9).contains(&marker) {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 {
            return None;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if i + 9 > bytes.len() {
                return None;
            }
            let height = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            return Some((width, height));
        }
        i += 2 + len;
    }
    None
}

/// WebP: VP8 (lossy) / VP8L (lossless) / VP8X (extended) のいずれか。
fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " => {
            // frame tag (0x9d 0x01 0x2a) の後|width(2)|height(2)|
            if bytes.len() < 27 || bytes[20] != 0x9d || bytes[21] != 0x01 || bytes[22] != 0x2a {
                return None;
            }
            let width = u16::from_le_bytes([bytes[23], bytes[24]]) & 0x3FFF;
            let height = u16::from_le_bytes([bytes[25], bytes[26]]) & 0x3FFF;
            Some((width as u32, height as u32))
        }
        b"VP8L" => {
            // signature(1) の後|width-1(14bit)|height-1(14bit)|...
            if bytes.len() < 25 {
                return None;
            }
            let packed = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let width = (packed & 0x3FFF) + 1;
            let height = ((packed >> 14) & 0x3FFF) + 1;
            Some((width, height))
        }
        b"VP8X" => {
            // flags(1) + reserved(3) の後|canvas width-1(3)|canvas height-1(3)|
            if bytes.len() < 30 {
                return None;
            }
            let width = 1 + (bytes[24] as u32 | (bytes[25] as u32) << 8 | (bytes[26] as u32) << 16);
            let height =
                1 + (bytes[27] as u32 | (bytes[28] as u32) << 8 | (bytes[29] as u32) << 16);
            Some((width, height))
        }
        _ => None,
    }
}

/// SVG: root `<svg>` の width/height/viewBox を読む (近似値)。
fn svg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let start = text.find("<svg")?;
    let end = text[start..].find('>').map(|i| start + i)?;
    let tag = &text[start..end];
    // viewBox="min-x min-y width height" を優先する。
    if let Some(view_box) = svg_attr(tag, "viewBox") {
        let numbers: Vec<f64> = view_box
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        if numbers.len() == 4 && numbers[2] > 0.0 && numbers[3] > 0.0 {
            return Some((numbers[2].round() as u32, numbers[3].round() as u32));
        }
    }
    let width = svg_attr(tag, "width").as_deref().and_then(svg_length)?;
    let height = svg_attr(tag, "height").as_deref().and_then(svg_length)?;
    (width > 0.0 && height > 0.0).then_some((width.round() as u32, height.round() as u32))
}

/// SVG タグ内の属性値を引用符ありで取り出す。
fn svg_attr(tag: &str, name: &str) -> Option<String> {
    let pos = tag.find(name)?;
    let rest = &tag[pos + name.len()..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &rest[1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

/// SVG の長さ値 ("120", "120px", "2em") を数値へ変換する。
fn svg_length(value: &str) -> Option<f64> {
    let value = value.trim();
    let end = value
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(value.len());
    value[..end].parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// テスト用の一時ディレクトリ (テスト終了時に削除)。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let base = std::env::temp_dir().join(format!(
                "nexus-assets-test-{}-{}",
                tag,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).expect("create temp dir");
            Self(base)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 最小のPNG (1x1, 不透明赤) を組み立てる。
    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        // IHDR だけを持つPNG (IDATなし)。ヘッダ寸法判定のテスト用。
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0u8; 4]);
        png
    }

    #[test]
    fn reads_files_under_root() {
        let tmp = TempDir::new("under");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.css"), b"body{}").unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        assert_eq!(
            net.load_path(&root.join("a.css")).map(|b| b.to_vec()),
            Some(b"body{}".to_vec())
        );
    }

    #[test]
    fn rejects_symlink_escaping_root() {
        let tmp = TempDir::new("escape");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        // ルート外 (別のディレクトリ) へのシンボリックリンク。
        let secret = tmp.path().join("secret.txt");
        std::fs::write(&secret, b"TOP SECRET").unwrap();
        let link = root.join("link.txt");
        std::os::unix::fs::symlink(&secret, &link).unwrap();

        let net = LocalNet::new(vec![root.clone()]);
        // 字面 starts_with だと passes するが、canonicalize 後は
        // ルートの外を指すので拒否されなければならない。
        assert!(net.load_path(&link).is_none());
    }

    #[test]
    fn rejects_files_outside_root() {
        let tmp = TempDir::new("outside");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, b"nope").unwrap();
        let net = LocalNet::new(vec![root]);
        assert!(net.load_path(&outside).is_none());
    }

    #[test]
    fn resolves_ui_prefix_from_roots() {
        let tmp = TempDir::new("ui-prefix");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("pixel.png"), tiny_png(2, 2)).unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        let bytes = net.load_path(Path::new("/ui/pixel.png")).expect("ui asset");
        assert!(bytes.starts_with(b"\x89PNG"));
    }

    #[test]
    fn cache_hit_avoids_rereading_the_file() {
        let tmp = TempDir::new("cache-hit");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        let first = net.load_path(&file).expect("first load");
        // 2回目はキャッシュ (同一プロセス共有) から返る。
        let second = net.load_path(&file).expect("second load");
        assert_eq!(first.to_vec(), second.to_vec());
        assert_eq!(second.to_vec(), b"one".to_vec());
    }

    #[test]
    fn cache_counts_hits_and_misses() {
        // グローバル統計は並列テストで混ざるため、キャッシュ単体で数える。
        let mut cache = AssetCache::new(1024, 8);
        let stamp = FileStamp {
            len: 3,
            mtime: None,
        };
        let path = PathBuf::from("/x");
        assert!(cache.get(&path, stamp).is_none());
        cache.insert(path.clone(), Bytes::from_static(b"abc"), stamp);
        assert!(cache.get(&path, stamp).is_some());
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn cache_is_invalidated_when_the_file_changes() {
        let tmp = TempDir::new("cache-stale");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        let first = net.load_path(&file).expect("first load");
        assert_eq!(first.to_vec(), b"one".to_vec());
        // 少し待ってmtimeを変える (分解能が足りない環境でも違う値になるよう
        // 長さも変えておく)。
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, b"three-longer").unwrap();
        let second = net.load_path(&file).expect("second load");
        assert_eq!(second.to_vec(), b"three-longer".to_vec());
    }

    #[test]
    fn oversized_file_is_rejected() {
        let tmp = TempDir::new("too-large");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        // 上限未満は通る。
        let small = root.join("small.bin");
        std::fs::write(&small, vec![0u8; 16]).unwrap();
        assert!(net.load_path(&small).is_some());
        // 上限超過 (sparse file) は拒否される。
        let big = root.join("big.bin");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_ASSET_BYTES + 1).unwrap();
        drop(file);
        assert!(net.load_path(&big).is_none());
    }

    #[test]
    fn oversized_pixels_are_rejected() {
        let tmp = TempDir::new("too-many-pixels");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("bomb.png");
        // ヘッダ上 8192x8192 (=64Mpx) のPNG。
        std::fs::write(&file, tiny_png(8192, 8192)).unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        assert!(net.load_path(&file).is_none());
    }

    #[test]
    fn failure_keys_cover_relative_and_absolute_forms() {
        // `<img src>` の属性値 (生の文字列) と fetch 側の解決済みURLを
        // 突き合わせられるよう、複数表記で記録される。
        let url = Url::parse("file:///ui/icons/mute.png").unwrap();
        let keys = failure_keys(&url);
        assert!(keys.contains(&"file:///ui/icons/mute.png".to_string()));
        assert!(keys.contains(&"/ui/icons/mute.png".to_string()));
        assert!(keys.contains(&"icons/mute.png".to_string()));

        // 絶対パス (base URL がテンプレートの index.html の場合)。
        let url = Url::parse("file:///opt/tpl/ui/logo.png").unwrap();
        let keys = failure_keys(&url);
        assert!(keys.contains(&"file:///opt/tpl/ui/logo.png".to_string()));
        assert!(keys.contains(&"/opt/tpl/ui/logo.png".to_string()));
        assert!(keys.contains(&"logo.png".to_string()));
    }

    #[test]
    fn failed_asset_lookup_uses_the_recorded_keys() {
        let failures = FailedAssets::default();
        for key in failure_keys(&Url::parse("file:///ui/missing.png").unwrap()) {
            failures.record(&key);
        }
        assert!(failures.contains("file:///ui/missing.png"));
        assert!(failures.contains("/ui/missing.png"));
        assert!(failures.contains("missing.png"));
        assert!(!failures.contains("other.png"));
        failures.clear();
        assert!(!failures.contains("missing.png"));
    }

    #[test]
    fn lru_evicts_the_least_recently_used_entry() {
        let mut cache = AssetCache::new(1024, 2);
        let stamp = FileStamp {
            len: 3,
            mtime: None,
        };
        let a = PathBuf::from("/a");
        let b = PathBuf::from("/b");
        let c = PathBuf::from("/c");
        cache.insert(a.clone(), Bytes::from_static(b"aaa"), stamp);
        cache.insert(b.clone(), Bytes::from_static(b"bbb"), stamp);
        // a を触ると b が最古になる。
        assert!(cache.get(&a, stamp).is_some());
        cache.insert(c.clone(), Bytes::from_static(b"ccc"), stamp);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.entries.contains_key(&a));
        assert!(cache.entries.contains_key(&c));
        assert!(!cache.entries.contains_key(&b));
        assert_eq!(cache.evictions, 1);
    }

    #[test]
    fn lru_respects_the_total_byte_limit() {
        let mut cache = AssetCache::new(10, 100);
        let stamp = FileStamp {
            len: 4,
            mtime: None,
        };
        cache.insert(PathBuf::from("/a"), Bytes::from_static(b"aaaa"), stamp);
        cache.insert(PathBuf::from("/b"), Bytes::from_static(b"bbbb"), stamp);
        cache.insert(PathBuf::from("/c"), Bytes::from_static(b"cccc"), stamp);
        // 10バイト上限なので最古の1件が落ちる。
        assert!(cache.total_bytes <= 10);
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn detects_png_dimensions() {
        assert_eq!(image_dimensions(&tiny_png(12, 34)), Some((12, 34)));
    }

    #[test]
    fn detects_gif_dimensions() {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&7u16.to_le_bytes());
        gif.extend_from_slice(&9u16.to_le_bytes());
        assert_eq!(image_dimensions(&gif), Some((7, 9)));
    }

    #[test]
    fn detects_jpeg_dimensions() {
        let mut jpeg = vec![0xFF, 0xD8];
        // SOI の後、APP0 を挟んで SOF0。
        jpeg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00]);
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpeg.extend_from_slice(&20u16.to_be_bytes());
        jpeg.extend_from_slice(&40u16.to_be_bytes());
        jpeg.extend_from_slice(&[0x03]);
        assert_eq!(image_dimensions(&jpeg), Some((40, 20)));
    }

    #[test]
    fn detects_webp_dimensions() {
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&0u32.to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(b"VP8 ");
        webp.extend_from_slice(&0u32.to_le_bytes());
        webp.extend_from_slice(&[0x9d, 0x01, 0x2a]);
        webp.extend_from_slice(&64u16.to_le_bytes());
        webp.extend_from_slice(&32u16.to_le_bytes());
        assert_eq!(image_dimensions(&webp), Some((64, 32)));
    }

    #[test]
    fn detects_svg_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"></svg>"#;
        assert_eq!(image_dimensions(svg), Some((120, 60)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"></svg>"#;
        assert_eq!(image_dimensions(svg), Some((10, 20)));
    }

    #[test]
    fn unknown_format_has_no_dimensions() {
        assert_eq!(image_dimensions(b"not an image"), None);
    }
}
