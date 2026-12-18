//! CLI引数の解析 (環境変数 MISTY_* への反映)。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。

use crate::js;

/// CLI で受け付ける操作。環境変数へ反映するか、ヘルプ/バージョン表示。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CliAction {
    Set {
        key: &'static str,
        value: String,
    },
    Help,
    Version,
    NewTemplate(String),
    /// テンプレート/設定JSを起動せずに検証する (`--check-template`)。
    CheckTemplate(String),
}

pub(crate) const USAGE: &str = "\
Misty Compositor

使い方: misty-compositor [options]

Options:
  -b, --backend <winit|drm|headless|auto>  バックエンド (既定: 自動判定)
  -t, --template <name>                    テンプレート名 (MISTY_TEMPLATE、既定 standard)
      --new-template <name>                 templates/<name>/ を雛形から生成して終了
      --check-template <name|path>          テンプレート/設定JSを検証して終了 (終了コード)
  -c, --config <path>                      JS設定ファイル (MISTY_CONFIG)
  -s, --socket <name>                      Waylandソケット名 (MISTY_SOCKET)
      --output <spec>                      使用出力 (MISTY_OUTPUT)
      --scale <factor>                     フラクショナルスケール (MISTY_SCALE)
      --refresh <hz>                       リフレッシュレート (MISTY_REFRESH)
      --drm-device <path>                  DRMデバイス (MISTY_DRM_DEVICE)
  -h, --help                               このヘルプを表示
  -V, --version                            バージョンを表示

環境変数 (MISTY_*) でも同じ設定ができる。CLI が優先される。
";

/// 引数を解析する。値が必要なオプションの欠落はエラー文字列を返す。
pub(crate) fn parse_cli_args<I: IntoIterator<Item = String>>(
    args: I,
) -> Result<Vec<CliAction>, String> {
    let mut out = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let take = |name: &str, it: &mut dyn Iterator<Item = String>| {
            it.next().ok_or_else(|| format!("{name} requires a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => out.push(CliAction::Help),
            "-V" | "--version" => out.push(CliAction::Version),
            "-b" | "--backend" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_BACKEND",
                    value: v,
                })
            }
            "-t" | "--template" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_TEMPLATE",
                    value: v,
                })
            }
            "--new-template" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::NewTemplate(v))
            }
            "--check-template" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::CheckTemplate(v))
            }
            "-c" | "--config" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_CONFIG",
                    value: v,
                })
            }
            "-s" | "--socket" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_SOCKET",
                    value: v,
                })
            }
            "--output" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_OUTPUT",
                    value: v,
                })
            }
            "--scale" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_SCALE",
                    value: v,
                })
            }
            "--refresh" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_REFRESH",
                    value: v,
                })
            }
            "--drm-device" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "MISTY_DRM_DEVICE",
                    value: v,
                })
            }
            "--" => break,
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(out)
}

/// CLI を環境変数へ反映する。ヘルプ/バージョン/不正引数ではその場で終了する。
pub(crate) fn apply_cli_args() {
    let actions = match parse_cli_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    for action in actions {
        match action {
            CliAction::Help => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            CliAction::Version => {
                println!("misty-compositor {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            CliAction::Set { key, value } => {
                // 安全: シングルスレッド起動前 (edition 2021)。
                std::env::set_var(key, value);
            }
            CliAction::NewTemplate(name) => match js::scaffold_template(&name) {
                Ok(path) => {
                    println!("created template: {}", path.display());
                    println!("  run: misty-compositor --template {name}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            },
            CliAction::CheckTemplate(target) => match js::check_template(&target) {
                Ok(()) => {
                    println!("ok: {target}");
                    std::process::exit(0);
                }
                Err(issues) => {
                    eprintln!("check failed: {target}");
                    for i in &issues {
                        eprintln!("  - {i}");
                    }
                    std::process::exit(2);
                }
            },
        }
    }
}

#[cfg(test)]
mod cli_tests {
    use super::{parse_cli_args, CliAction};

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn check_template_maps_to_action() {
        assert_eq!(
            parse_cli_args(args(&["--check-template", "atlas"])).unwrap(),
            vec![CliAction::CheckTemplate("atlas".to_string())]
        );
    }

    #[test]
    fn help_and_version() {
        assert_eq!(
            parse_cli_args(args(&["--help"])).unwrap(),
            vec![CliAction::Help]
        );
        assert_eq!(
            parse_cli_args(args(&["-V"])).unwrap(),
            vec![CliAction::Version]
        );
    }

    #[test]
    fn long_and_short_options_map_to_env() {
        let parsed = parse_cli_args(args(&[
            "--backend",
            "drm",
            "-t",
            "standard",
            "-c",
            "/tmp/n.js",
            "--scale",
            "1.5",
            "--refresh",
            "120",
            "--output",
            "HDMI-A-1",
            "--drm-device",
            "/dev/dri/card1",
            "-s",
            "wayland-x",
        ]))
        .unwrap();
        let pairs: Vec<(&str, &str)> = parsed
            .iter()
            .map(|a| match a {
                CliAction::Set { key, value } => (*key, value.as_str()),
                _ => panic!("unexpected {a:?}"),
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("MISTY_BACKEND", "drm"),
                ("MISTY_TEMPLATE", "standard"),
                ("MISTY_CONFIG", "/tmp/n.js"),
                ("MISTY_SCALE", "1.5"),
                ("MISTY_REFRESH", "120"),
                ("MISTY_OUTPUT", "HDMI-A-1"),
                ("MISTY_DRM_DEVICE", "/dev/dri/card1"),
                ("MISTY_SOCKET", "wayland-x"),
            ]
        );
    }

    #[test]
    fn missing_value_and_unknown_option_error() {
        assert!(parse_cli_args(args(&["--config"])).is_err());
        assert!(parse_cli_args(args(&["--nope"])).is_err());
    }

    #[test]
    fn double_dash_stops_parsing() {
        assert!(parse_cli_args(args(&["--", "--help"])).unwrap().is_empty());
    }
}
