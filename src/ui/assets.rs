//! `/ui/` 配下のファイルのみ許可するローカルリソースローダ。
//!
//! Blitz の `NetProvider` に差し込み、`file:` スキームのうち探索ルート
//! (アクティブテンプレートの `ui/`、`_shared/` 等) 配下だけを読む。
//! `http(s)` 等の外部リソースは既定で拒否する (空バイトで完了させ、
//! 描画が pending のまま止まるのを防ぐ)。

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};

pub(crate) struct LocalNet {
    roots: Vec<PathBuf>,
}

impl LocalNet {
    pub(crate) fn new(roots: Vec<PathBuf>) -> Arc<Self> {
        Arc::new(Self { roots })
    }

    fn load(&self, url: &Url) -> Option<Vec<u8>> {
        if url.scheme() != "file" {
            return None;
        }
        let path = url.to_file_path().ok()?;
        // `/ui/<rel>` を探索ルートから解決する。
        if let Ok(rel) = path.strip_prefix("/ui") {
            for root in &self.roots {
                if let Some(full) = safe_under(root, rel) {
                    if let Ok(bytes) = std::fs::read(&full) {
                        return Some(bytes);
                    }
                }
            }
            return None;
        }
        // 探索ルート配下の実ファイル (テンプレートの相対資産など)。
        for root in &self.roots {
            if path.starts_with(root) {
                if let Ok(bytes) = std::fs::read(&path) {
                    return Some(bytes);
                }
            }
        }
        None
    }
}

impl NetProvider for LocalNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.clone();
        let data = self.load(&url).unwrap_or_default();
        // 失敗時も空バイトで完了させ、描画が pending で止まるのを防ぐ。
        handler.bytes(url.to_string(), Bytes::from(data));
    }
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
