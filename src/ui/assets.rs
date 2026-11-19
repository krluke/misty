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
        self.load_path(&path)
    }

    /// 探索ルート配下のファイルを読み出す。ルート外は `None`。
    fn load_path(&self, path: &Path) -> Option<Vec<u8>> {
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
        // ルートと候補を canonicalize してから比較する。
        // 字面 `starts_with` のままだと、ルート内のシンボリックリンクで
        // 根の外 (他ユーザーのファイル等) へ脱出できてしまう。
        for root in &self.roots {
            let (Ok(canon_root), Ok(canon_path)) = (root.canonicalize(), path.canonicalize())
            else {
                continue;
            };
            if canon_path.starts_with(&canon_root) {
                if let Ok(bytes) = std::fs::read(&canon_path) {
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

#[cfg(test)]
mod tests {
    use super::LocalNet;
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

    #[test]
    fn reads_files_under_root() {
        let tmp = TempDir::new("under");
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.css"), b"body{}").unwrap();
        let net = LocalNet::new(vec![root.clone()]);
        assert_eq!(
            net.load_path(&root.join("a.css")).as_deref(),
            Some(&b"body{}"[..])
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
}
