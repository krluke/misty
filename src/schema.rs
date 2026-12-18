//! JSON 入力スキーマの単一正本 (Q-6: JS/HTTP API の parity)。
//!
//! JS (`Misty.configure` 等) と HTTP (`POST /api/configure` 等) は同じJSONを
//! 受理し、**同じキー**を受け付ける必要がある。かつ同じキーを拒否해야する。
//! 従来は「実装側の受理キー (serde の構造体)」と「検証側の許可キー (手書きの
//! リスト)」が別管理で、`layout.preset` や `keybinds[].when` のように
//! **HTTP だけが実装済みのキーを拒否する** drift が実際に発生していた。
//!
//! そこで各JSONオブジェクト型を [`json_schema!`] で定義し、受理キー名
//! (`KEYS`) を型定義から生成する。検証 (`src/config.rs`) はこの表だけを参照
//! するため、検証と実装がずれることは構造的に起きない。

/// JSONオブジェクト型と、その型が受け付けるキー名 (`KEYS`) を同時に定義する。
///
/// - フィールドの型はそのまま書く (`Option<T>` は呼び出し側の責務)。
/// - JSON側のキー名は `=> "キー名"` で指定する (Rust側のフィールド名と
///   同じでも必須)。
/// - 生成される `KEYS` が検証側の許可キーリストになる。
macro_rules! json_schema {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                $fvis:vis $field:ident : $ty:ty => $key:literal
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $(
                $(#[$fmeta])*
                #[serde(rename = $key)]
                $fvis $field: $ty,
            )*
        }

        impl $name {
            /// この型が受け付けるJSONのキー名 (単一正本)。
            pub(crate) const KEYS: &'static [&'static str] = &[ $( $key ),* ];
        }
    };
}

pub(crate) use json_schema;

/// 未知キーを検出する (タイポ検出)。
///
/// `allowed` に無いキーはエラーにする。値がオブジェクトでない場合は
/// 何もしない (型エラーの検証は serde 側 / 各セクションの検証に任せる)。
pub(crate) fn check_unknown_keys(
    value: &serde_json::Value,
    allowed: &[&str],
    ctx: &str,
    errors: &mut Vec<String>,
) {
    if let Some(obj) = value.as_object() {
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                errors.push(format!("{ctx}.{key}: unknown key"));
            }
        }
    }
}
